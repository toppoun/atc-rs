"""Starts the program of an atc debug session. Runs inside LLDB, once per start.

lldb-dap runs its `launchCommands` for the first start and again for every Restart, after it
ended the previous process. Each run

1. asks the owner of the session (atc) for the next execution generation,
2. waits for the answer to exactly this request and checks the files it names,
3. creates the program with these files as its standard streams, stopped before its first
   instruction, and starts a guard in its process group,
4. waits until the owner has seen both output streams connected, and returns. lldb-dap then
   lets the program run. If anything is missing, the program is ended before it ran.

Every request has a new nonce and only answers with the same nonce count, so nothing that an
earlier run left can start a program.

When the adapter host wants the session to end, or disappears, a thread ends the program
through LLDB. Only the debug server can reap the program it traces; if it is killed instead,
macOS keeps the ended program as a zombie until the next boot. The thread waits while a program
is being created: one that ended before its identity is known could not be confirmed to be gone.

The adapter host passes the session in ATC_DEBUGGER_* variables. LLDB 1703 embeds Python 3.9.
"""
import ctypes
import fcntl
import json
import os
import select
import stat
import subprocess
import sys
import threading
import time
import types

PREFIX = "ATC_DEBUGGER_"
READY_SECONDS = 10
GUARD_SECONDS = 10
GO_SECONDS = 10
POLL_SECONDS = 0.01
MAX_FILE_BYTES = 64 * 1024


# Every run has new globals. What all runs of one adapter share is kept in a module.
SHARED = sys.modules.setdefault("atc_debugger_shared", types.ModuleType("atc_debugger_shared"))
if not hasattr(SHARED, "creating"):
    SHARED.creating = threading.Lock()  # Held from the creation of a program to its record.
    SHARED.ending = False  # The host asked to end. A program created after that never runs.


class LaunchError(Exception):
    pass


class ProcBsdInfo(ctypes.Structure):
    """The start of `struct proc_bsdinfo` (sys/proc_info.h), padded to its full size."""

    _fields_ = [
        ("before_start", ctypes.c_uint8 * 120),
        ("start_seconds", ctypes.c_uint64),
        ("start_microseconds", ctypes.c_uint64),
    ]


def process_identity(pid):
    info = ProcBsdInfo()
    size = ctypes.sizeof(info)
    library = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    flavor = 3  # PROC_PIDTBSDINFO
    if library.proc_pidinfo(pid, flavor, ctypes.c_uint64(0), ctypes.byref(info), size) != size:
        raise LaunchError("the new process %d cannot be identified" % pid)
    return {"pid": pid, "startSeconds": info.start_seconds, "startMicroseconds": info.start_microseconds}


def publish(path, value):
    """Write a complete file under an unused name. Raises FileExistsError if it exists."""
    temporary = os.path.join(os.path.dirname(path), ".%s.tmp" % os.urandom(16).hex())
    descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(descriptor, "w") as file:
            json.dump(value, file)
        os.link(temporary, path)
    finally:
        os.unlink(temporary)


def open_checked(path):
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    status = os.fstat(descriptor)
    if not stat.S_ISREG(status.st_mode) or status.st_uid != os.getuid():
        os.close(descriptor)
        raise LaunchError("not a private regular file: %s" % path)
    return descriptor, status


def read(path):
    try:
        descriptor, status = open_checked(path)
    except FileNotFoundError:
        return None
    with os.fdopen(descriptor, "rb") as file:
        if status.st_size > MAX_FILE_BYTES:
            raise LaunchError("file is too large: %s" % path)
        return json.loads(file.read().decode("utf-8"))


class Session:
    def __init__(self, environment):
        self.id = environment[PREFIX + "SESSION"]
        self.directory = environment[PREFIX + "SESSION_DIR"]
        self.adapter = int(environment[PREFIX + "ADAPTER"])
        self.adapter_nonce = environment[PREFIX + "ADAPTER_NONCE"]
        self.atc = environment[PREFIX + "ATC"]
        self.nonce = os.urandom(16).hex()
        self.generation = None

    def path(self, kind):
        return os.path.join(self.directory, "gen", "%d.%s.json" % (self.generation, kind))

    def publish(self, kind, **value):
        publish(self.path(kind), dict(value, nonce=self.nonce))

    def owner_lives(self):
        """The owner holds an exclusive lock for as long as it lives and wants the session."""
        descriptor = os.open(os.path.join(self.directory, "owner.lock"), os.O_RDONLY | os.O_NOFOLLOW)
        try:
            fcntl.flock(descriptor, fcntl.LOCK_SH | fcntl.LOCK_NB)
            return False
        except BlockingIOError:
            return True
        finally:
            os.close(descriptor)

    def request_generation(self):
        self.generation = 1
        while True:
            try:
                self.publish("request", session=self.id, adapter=self.adapter,
                             adapterNonce=self.adapter_nonce, generation=self.generation)
                return
            except FileExistsError:
                self.generation += 1

    def answer(self, kind, seconds):
        """The owner's answer to this request. An answer to another one is an error."""
        deadline = time.monotonic() + seconds
        while True:
            value = read(self.path(kind))
            if value is not None:
                if value.get("nonce") != self.nonce:
                    raise LaunchError("the answer belongs to another request")
                return value
            if not self.owner_lives():
                raise LaunchError("atc has ended")
            if time.monotonic() > deadline:
                raise LaunchError("atc did not answer in time")
            time.sleep(POLL_SECONDS)


def check_file(reference, is_expected, kind):
    """LLDB creates a regular file where a FIFO is missing, so look before it opens a path."""
    status = os.lstat(reference["path"])
    same = (status.st_dev, status.st_ino) == (reference["device"], reference["inode"])
    private = status.st_uid == os.getuid() and stat.S_IMODE(status.st_mode) == 0o600
    if not (is_expected(status.st_mode) and same and private):
        raise LaunchError("%s was replaced: %s" % (kind, reference["path"]))


def create(lldb, debugger, grant):
    """Create the program, stopped before its first instruction."""
    target = debugger.GetSelectedTarget()
    if not target.IsValid():
        raise LaunchError("the program could not be loaded")
    info = lldb.SBLaunchInfo([])
    info.SetWorkingDirectory(grant["cwd"])
    info.SetEnvironmentEntries(
        ["%s=%s" % item for item in os.environ.items() if not item[0].startswith(PREFIX)], False)
    info.AddOpenFileAction(0, grant["stdin"]["path"], True, False)
    info.AddOpenFileAction(1, grant["stdout"]["path"], False, True)
    info.AddOpenFileAction(2, grant["stderr"]["path"], False, True)
    info.SetLaunchFlags(info.GetLaunchFlags() | lldb.eLaunchFlagStopAtEntry)
    asynchronous = debugger.GetAsync()
    debugger.SetAsync(False)  # Return only when the program exists and is stopped.
    try:
        error = lldb.SBError()
        process = target.Launch(info, error)
    finally:
        debugger.SetAsync(asynchronous)
    if error.Fail() or not process.IsValid():
        raise LaunchError(error.GetCString() or "LLDB could not start the program")


def start_guard(session, process):
    guard = subprocess.Popen(
        [session.atc, "debugger", "group-guard", "--session", session.id,
         "--generation", str(session.generation), "--nonce", session.nonce,
         "--pid", str(process["pid"]), "--start-seconds", str(process["startSeconds"]),
         "--start-microseconds", str(process["startMicroseconds"])],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    ready, _, _ = select.select([guard.stdout], [], [], GUARD_SECONDS)
    if not ready or guard.stdout.readline().strip() != b"ready":
        raise LaunchError("the process guard did not start")


def end_with_host(debugger):
    """End the program when the host closes its end of a pipe. Started once per adapter."""
    descriptor = os.environ.pop(PREFIX + "END", None)
    if descriptor is None:
        return
    descriptor = int(descriptor)
    os.set_inheritable(descriptor, False)

    def wait():
        os.read(descriptor, 1)  # Nothing is ever written.
        SHARED.ending = True
        while True:  # A start that is under way must not slip through.
            with SHARED.creating:
                process = debugger.GetSelectedTarget().GetProcess()
                if process.IsValid() and process.is_alive:
                    process.Kill()
            time.sleep(POLL_SECONDS)

    threading.Thread(target=wait, daemon=True).start()


def end(debugger, process):
    """End a program that has not run yet."""
    asynchronous = debugger.GetAsync()
    debugger.SetAsync(False)
    try:
        process.Kill()
    finally:
        debugger.SetAsync(asynchronous)


def start(lldb, debugger, session):
    session.request_generation()
    process = identity = None
    created = False
    pid = 0
    try:
        ready = session.answer("ready", READY_SECONDS)
        expected = (session.id, session.adapter, session.generation)
        if (ready["session"], ready["adapter"], ready["generation"]) != expected:
            raise LaunchError("the answer belongs to another session")
        if ready["answer"] != "launch":
            raise LaunchError(ready.get("message") or "atc refused to start the program")
        grant = ready["grant"]
        if grant["kind"] != "files":
            raise LaunchError("atc gave a permission that this hook does not know")
        check_file(grant["stdin"], stat.S_ISREG, "the input")
        check_file(grant["stdout"], stat.S_ISFIFO, "the output stream")
        check_file(grant["stderr"], stat.S_ISFIFO, "the error stream")
        with SHARED.creating:
            # The host asked to end before the creation: nothing is created, and the record says
            # so (I-2 of DBG2_1_REVIEW_R1.md). Read under the lock, so that a request to end that
            # comes later finds this creation and its record.
            if SHARED.ending:
                raise LaunchError("the debug adapter is ending")
            try:
                create(lldb, debugger, grant)
                created = True
            finally:
                # Also what a creation that failed has left.
                process = debugger.GetSelectedTarget().GetProcess()
                pid = process.GetProcessID() if process.IsValid() else 0
            identity = process_identity(pid)
            session.publish("launched", process=identity)
            # The host may have waited for this creation to end the program (R3-1).
            if SHARED.ending:
                raise LaunchError("the debug adapter is ending")
        start_guard(session, identity)
        go = session.answer("go", GO_SECONDS)
        if not go["proceed"]:
            raise LaunchError(go["message"])
    except Exception as error:
        if pid:
            end(debugger, process)
        # The number alone can still show later that nothing is left.
        session.publish("failed", message=str(error) or type(error).__name__,
                        launched=created or pid > 0, process=identity, pid=pid or None)
        raise


def launch(lldb, debugger):
    session = Session(os.environ)
    end_with_host(debugger)
    try:
        start(lldb, debugger, session)
    except Exception as error:
        # The traceback of an expected failure would only hide the reason.
        print("atc: the program was not started: %s" % error)
