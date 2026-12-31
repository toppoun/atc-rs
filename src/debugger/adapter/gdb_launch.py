"""The launch hook of GDB for one adapter of an atc debug session on Windows.

GDB runs it before it reads the debug protocol (`gdb -nh -q -x <hook> -i=dap`, see `gdb.rs`, which
wraps it), and every adapter runs one generation of the program. It

1. removes the variables of the hook from the environment of the program,
2. makes the printers of values safe: one that fails shows an error as its value instead of failing
   the whole request, a map shows all of its elements, and a large container, or one that is not
   constructed yet, does not keep GDB busy (DBG1_WINDOWS_SPEC.md 16.4, and 16.13 for the limits),
3. records the program in `gen/<n>.launched.json` as soon as it exists, with its number and start
   time, so that the owner can find it in the job of the adapter,
4. stops it at the start of `main`, in a breakpoint that the editor never sees, and lets it go on
   only once the owner has answered this request with `go`. Without that answer, with a refusal,
   when the owner is gone, or for any process other than the one that it recorded, it records why
   in `gen/<n>.failed.json`, ends that process, and keeps it stopped where it is: the program never
   runs past the start of `main` without the permission. If that process cannot be identified or
   the system does not take the order to end it, GDB ends at once instead, whether or not the
   record could be written,
5. gives the output of a command also when the code page of Windows cannot read it, so that the
   program can be stepped through lines with any text,
6. gives what GDB writes more room, so that many breakpoints do not hang it. Where that cannot be
   done, GDB is used as it is, with a line in the debug console that says so,
7. starts the part that reads the variables for the screen of atc (`gdb_values.py` with
   `values_core.py`), and the one that makes F10 fast on a loop that is written on one line
   (`gdb_step.py`). They come last, and nothing above depends on them: if one cannot start, there
   are only no variables, or F10 stays as slow there as GDB is.

A breakpoint of the user at the same place still stops, and so do breakpoints in constructors,
which run before `main`. The answer is looked for only once `main` is reached, so a long stop
before it does not count against its limit. What runs before `main` is not checked
(DBG1_WINDOWS_SPEC.md 5.3).

GDB goes on after an error in a script that it runs, and it would run the program without the
check. So whatever keeps this from being installed is raised, after it was recorded if it could be,
and the wrapper ends GDB at once. GDB also goes on when it cannot read this file at all, so the last
step of the installation is a mark, and the command that GDB runs after this file ends it without
the mark (`INSTALLED` in `gdb.rs`).

The host passes the session in ATC_DEBUGGER_* variables.
"""
import ctypes
import itertools
import json
import msvcrt
import os
import stat
import time
from ctypes import wintypes

import gdb

PREFIX = "ATC_DEBUGGER_"
# The attribute of the module `gdb` that says that the hook was installed completely, with the nonce
# of the request (`INSTALLED` in `gdb.rs` checks it).
MARK = "atc_launch_hook"
GO_SECONDS = 10
POLL_SECONDS = 0.005
# How many polls for the answer go by between two looks at the lock of the owner.
OWNER_EVERY = 4
MAX_FILE_BYTES = 64 * 1024
# The exit code of a program that the hook ends before it ran.
ENDED = 1
# The exit code of GDB when the hook cannot keep a program from running past the start of main
# (`HOOK_FAILED` in `gdb.rs`, the same as when the hook cannot be installed).
HOOK_FAILED = 9
# 1601-01-01 to 1970-01-01 in units of 100 ns, as Rust has it (`process.rs`, `since_epoch`).
EPOCH = 116444736000000000

GENERIC_READ = 0x80000000
SHARE_ALL = 0x7
OPEN_EXISTING = 3
FILE_FLAG_OPEN_REPARSE_POINT = 0x00200000
LOCKFILE_FAIL_IMMEDIATELY = 0x1
ERROR_FILE_NOT_FOUND = 2
ERROR_PATH_NOT_FOUND = 3
ERROR_SHARING_VIOLATION = 32
ERROR_LOCK_VIOLATION = 33
PROCESS_TERMINATE = 0x0001
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000


class HookError(Exception):
    pass


def describe(error):
    return str(error) or type(error).__name__


# ---------------------------------------------------------------------------------------------
# The system.

HANDLE = ctypes.c_void_p
INVALID_HANDLE = ctypes.c_void_p(-1).value


class FileTime(ctypes.Structure):
    _fields_ = [("low", wintypes.DWORD), ("high", wintypes.DWORD)]


class Overlapped(ctypes.Structure):
    _fields_ = [
        ("internal", ctypes.c_size_t),
        ("internal_high", ctypes.c_size_t),
        ("offset", wintypes.DWORD),
        ("offset_high", wintypes.DWORD),
        ("event", HANDLE),
    ]


KERNEL32 = ctypes.WinDLL("kernel32", use_last_error=True)
KERNEL32.CreateFileW.argtypes = [
    wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD,
    wintypes.DWORD, HANDLE,
]
KERNEL32.CreateFileW.restype = HANDLE
KERNEL32.LockFileEx.argtypes = [
    HANDLE, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD,
    ctypes.POINTER(Overlapped),
]
KERNEL32.LockFileEx.restype = wintypes.BOOL
KERNEL32.UnlockFileEx.argtypes = [
    HANDLE, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, ctypes.POINTER(Overlapped),
]
KERNEL32.UnlockFileEx.restype = wintypes.BOOL
KERNEL32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
KERNEL32.OpenProcess.restype = HANDLE
KERNEL32.GetProcessTimes.argtypes = [HANDLE] + [ctypes.POINTER(FileTime)] * 4
KERNEL32.GetProcessTimes.restype = wintypes.BOOL
KERNEL32.TerminateProcess.argtypes = [HANDLE, wintypes.UINT]
KERNEL32.TerminateProcess.restype = wintypes.BOOL
KERNEL32.CloseHandle.argtypes = [HANDLE]
KERNEL32.CloseHandle.restype = wintypes.BOOL


def failure(what):
    return HookError("%s (error %d)" % (what, ctypes.get_last_error()))


def owner_lives(path):
    """The owner holds an exclusive lock on this file for as long as it lives and wants the session."""
    handle = KERNEL32.CreateFileW(
        path, GENERIC_READ, SHARE_ALL, None, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, None)
    if handle is None or handle == INVALID_HANDLE:
        raise failure("the lock of atc cannot be looked at")
    try:
        overlapped = Overlapped()
        whole = 0xFFFFFFFF
        if KERNEL32.LockFileEx(
                handle, LOCKFILE_FAIL_IMMEDIATELY, 0, whole, whole, ctypes.byref(overlapped)):
            KERNEL32.UnlockFileEx(handle, 0, whole, whole, ctypes.byref(overlapped))
            return False
        if ctypes.get_last_error() == ERROR_LOCK_VIOLATION:
            return True
        raise failure("the lock of atc cannot be looked at")
    finally:
        KERNEL32.CloseHandle(handle)


def start_time(handle):
    times = [FileTime() for _ in range(4)]
    if not KERNEL32.GetProcessTimes(handle, *[ctypes.byref(time) for time in times]):
        raise failure("the start time of the program cannot be read")
    # Integers only, rounded down, exactly as Rust does: the identity has to match to the unit.
    ticks = ((times[0].high << 32) | times[0].low) - EPOCH
    if ticks < 0:
        raise HookError("the start time of the program is not valid")
    return ticks // 10000000, (ticks % 10000000) // 10


def identify(pid):
    """The number and the start time of a process, as `bridge::ProcessId` has them."""
    handle = KERNEL32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        raise failure("the program (process %d) cannot be looked at" % pid)
    try:
        seconds, microseconds = start_time(handle)
    finally:
        KERNEL32.CloseHandle(handle)
    return {"pid": pid, "startSeconds": seconds, "startMicroseconds": microseconds}


def end(identity):
    """Tells the process that `identity` names to end, if it is still that one. Whether the system
    took that order: only then can the process run no further, also when GDB lets it go on."""
    handle = KERNEL32.OpenProcess(
        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, False, identity["pid"])
    if not handle:
        return False
    try:
        seconds, microseconds = start_time(handle)
        if (seconds, microseconds) != (identity["startSeconds"], identity["startMicroseconds"]):
            return False
        return bool(KERNEL32.TerminateProcess(handle, ENDED))
    finally:
        KERNEL32.CloseHandle(handle)


# ---------------------------------------------------------------------------------------------
# The session.


def is_token(text):
    return len(text) == 32 and all(character in "0123456789abcdef" for character in text)


def is_number(text):
    return 0 < len(text) <= 4 and all(character in "0123456789" for character in text) \
        and 0 < int(text) <= 1000


class Session:
    def __init__(self, environment):
        def value(name, is_valid):
            text = environment.get(PREFIX + name, "")
            if not is_valid(text):
                raise HookError("the variable %s%s is missing or not valid" % (PREFIX, name))
            return text

        self.id = value("SESSION", is_token)
        self.directory = value("SESSION_DIR", os.path.isabs)
        self.adapter = int(value("ADAPTER", is_number))
        self.generation = int(value("GENERATION", is_number))
        self.nonce = value("NONCE", is_token)
        self.generations = os.path.join(self.directory, "gen")
        self.owner_lock = os.path.join(self.directory, "owner.lock")
        if not os.path.isdir(self.generations):
            raise HookError("the session has no directory %s" % self.generations)

    def path(self, kind):
        return os.path.join(self.generations, "%d.%s.json" % (self.generation, kind))

    def publish(self, kind, **value):
        """Writes a complete file under a name that nothing has yet. Raises if one has it."""
        value["nonce"] = self.nonce
        temporary = os.path.join(self.generations, ".%s.tmp" % os.urandom(16).hex())
        with open(temporary, "x", encoding="utf-8") as file:
            json.dump(value, file)
        try:
            os.rename(temporary, self.path(kind))  # Never replaces a file on Windows.
        except BaseException:
            os.remove(temporary)
            raise

    def read(self, kind):
        """A published file, or None while there is none or it cannot be opened yet.

        atc moves a file to its name with a handle that may delete it. Python's `open` does not
        share deleting, so right after the move it failed with a sharing violation, and only an
        errno that tells nothing apart (seen in DBG1-WF). This opens it sharing everything, as atc
        does. A sharing violation that is left (another program holds the file) is "not yet":
        whoever waits for the file looks again until its deadline."""
        handle = KERNEL32.CreateFileW(
            self.path(kind), GENERIC_READ, SHARE_ALL, None, OPEN_EXISTING, 0, None)
        if handle is None or handle == INVALID_HANDLE:
            error = ctypes.get_last_error()
            if error in (ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION):
                return None
            raise HookError("%s cannot be opened (error %d)" % (self.path(kind), error))
        try:
            descriptor = msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
        except BaseException:
            KERNEL32.CloseHandle(handle)
            raise
        with os.fdopen(descriptor, "rb") as file:
            status = os.fstat(file.fileno())
            if not stat.S_ISREG(status.st_mode) or status.st_size > MAX_FILE_BYTES:
                raise HookError("not a file of atc: %s" % self.path(kind))
            return json.loads(file.read().decode("utf-8"))


# ---------------------------------------------------------------------------------------------
# The check.


class Launch:
    def __init__(self, session):
        self.session = session
        self.program = None  # Its identity, once it is recorded.
        self.passed = False
        self.failure = None
        self.gate = None
        self.ended = set()  # The processes that the system was told to end.

    def fail(self, message, identity=None):
        """Records why the program may not run, once, and ends the process. It stays stopped.

        The record is published if it can be, but nothing depends on it. What keeps the program
        from running past this point when the user goes on is that the system took the order to end
        it. If the process cannot be identified, or the order was not taken, GDB ends at once, and
        the system ends the program with its debugger. That is no proof that it is gone: atc's job
        of the adapter proves it, as for every end (DBG1_WINDOWS_SPEC.md 17).
        """
        if self.failure is None:
            self.failure = message
            recorded = identity or self.program
            try:
                self.session.publish(
                    "failed", message=message, launched=recorded is not None, process=recorded,
                    pid=recorded["pid"] if recorded else None)
            except BaseException:  # noqa: BLE001 - nothing depends on the record
                pass
            try:
                gdb.write("atc: the program may not run: %s\n" % message, gdb.STDERR)
            except BaseException:  # noqa: BLE001
                pass
        key = None if identity is None else (
            identity["pid"], identity["startSeconds"], identity["startMicroseconds"])
        if key is not None and key not in self.ended:
            try:
                if end(identity):
                    self.ended.add(key)
            except BaseException:  # noqa: BLE001 - not ended, which is handled below
                pass
        if key is None or key not in self.ended:
            os._exit(HOOK_FAILED)

    def created(self, event):
        """The first thread of the program exists, before any of its code ran."""
        gdb.events.new_thread.disconnect(self.created)
        identity = None
        try:
            identity = identify(event.inferior_thread.inferior.pid)
            self.session.publish("launched", process=identity)
            self.program = identity
            # A program without `main` would never be stopped.
            if self.gate is None or self.gate.pending:
                self.fail("the program has no function main at which atc can check it", identity)
        except BaseException as error:  # noqa: BLE001 - an event handler must not raise
            self.fail("the program could not be recorded: %s" % describe(error), identity)

    def at_main(self):
        """Whether the program has to stay stopped at the start of main."""
        current = identify(gdb.selected_inferior().pid)
        if self.program is None:
            self.fail("the program was not recorded before it reached main", current)
            return True
        if current != self.program:
            # The adapter runs one program. Another one, started again in the same GDB, is not
            # checked by the owner.
            self.fail("a program that atc did not check reached main", current)
            return True
        if self.passed:
            return False
        if self.failure is not None:
            self.fail(self.failure, current)
            return True
        deadline = time.monotonic() + GO_SECONDS
        looks = 0
        while True:
            go = self.session.read("go")
            if go is not None:
                if go.get("nonce") != self.session.nonce:
                    self.fail("the answer of atc belongs to another request", current)
                    return True
                if go.get("proceed") is True:
                    self.passed = True
                    return False
                self.fail(go.get("message") or "atc refused to run the program", current)
                return True
            if looks % OWNER_EVERY == 0 and not owner_lives(self.session.owner_lock):
                self.fail("atc has ended", current)
                return True
            if time.monotonic() > deadline:
                self.fail("atc did not answer in time", current)
                return True
            looks += 1
            time.sleep(POLL_SECONDS)


class Gate(gdb.Breakpoint):
    """The internal breakpoint at the start of main. GDB goes on silently where it returns False."""

    def __init__(self, launch):
        super().__init__("main", internal=True, qualified=True)
        self.launch = launch

    def stop(self):
        try:
            return self.launch.at_main()
        except BaseException as error:  # noqa: BLE001 - stopping is the safe answer
            try:
                self.launch.fail("the program could not be checked: %s" % describe(error),
                                 identify(gdb.selected_inferior().pid))
            except BaseException:  # noqa: BLE001
                self.launch.fail("the program could not be checked: %s" % describe(error))
            return True


# ---------------------------------------------------------------------------------------------
# Printers. GDB's debug adapter fails a whole request for variables when one printer raises. It
# lists all children of a value to count them, at every stop, unless the printer tells their number
# (`num_children`), and to show some of them, unless the printer gives them one by one (`child`).

# The most children that a value is said to have. The adapter makes a list of this length when the
# value is opened, and a container can claim any number before it was constructed.
MAX_CHILDREN = 1 << 24
# The most buckets of a table that are looked through at a stop.
MAX_BUCKETS = 2 * MAX_CHILDREN
# How many children may be missing for an error to stand for each of them.
MAX_MISSING = 100


class NotShown(Exception):
    """A container has elements, but one row with this text stands for them."""

    def __init__(self):
        super().__init__("too large to show, or not constructed yet")


def error_text(error):
    return "<error: %s>" % describe(error)


def count_nodes(count, header, node, back):
    """`count`, the number of nodes of a container, if the container was constructed.

    The printer of any other could walk from node to node for ever. In a constructed one, `header`
    leads to `node`, whose `back` leads to `header` again. A value that a function returned has no
    address, and it was constructed.
    """
    count = int(count)
    if count and header.address is not None:
        here = int(header.address)
        if int(node) == here or int(node[back]) != here:
            raise NotShown
    return count


def count_tree(printer):
    tree = printer._val["_M_t"]["_M_impl"]
    header = tree["_M_header"]
    return count_nodes(tree["_M_node_count"], header, header["_M_parent"], "_M_parent")


def count_list(printer):
    header = printer._val["_M_impl"]["_M_node"]
    return count_nodes(header["_M_size"], header, header["_M_next"], "_M_prev")


def count_table(printer):
    """As `count_nodes`. One of the buckets leads back to the header; nothing tells which one."""
    table = printer._val["_M_h"]
    count, buckets = int(table["_M_element_count"]), int(table["_M_bucket_count"])
    load = float(table["_M_rehash_policy"]["_M_max_load_factor"])
    here = table["_M_before_begin"].address
    if count and here is not None:
        size = here.type.sizeof
        if not 0 < buckets <= MAX_BUCKETS or count > max(1000, load) * buckets:
            raise NotShown
        held = gdb.selected_inferior().read_memory(int(table["_M_buckets"]), buckets * size)
        if int(here).to_bytes(size, "little") not in bytes(held):
            raise NotShown
    return count


def count_bits(printer):
    words = printer._val["_M_w"]
    if words.address is None:
        held = words.bytes
    else:  # `bytes` refuses more than max-value-size.
        held = gdb.selected_inferior().read_memory(int(words.address), words.type.sizeof)
    return bin(int.from_bytes(bytes(held), "little")).count("1")


def count_inside(printer):
    """The children of an optional and the like are those of what it holds, or that itself."""
    if printer._contained_value is None:
        return 0
    if not hasattr(printer._visualizer, "children"):
        return 1
    return printer._visualizer.num_children()


# How many children a printer of libstdc++ lists, from what the container itself knows, for those
# that do not tell it, or not rightly, in GCC 16.1. A map lists a key and a value for each element.
COUNTS = {
    "StdMapPrinter": lambda printer: 2 * count_tree(printer),
    "StdSetPrinter": count_tree,
    "Tr1UnorderedMapPrinter": lambda printer: 2 * count_table(printer),
    "Tr1UnorderedSetPrinter": count_table,
    "StdListPrinter": count_list,
    "StdBitsetPrinter": count_bits,
    "StdInitializerListPrinter": lambda printer: int(printer._val["_M_len"]),
    "StdExpOptionalPrinter": count_inside,
    "StdVariantPrinter": count_inside,
    "StdExpAnyPrinter": count_inside,
}

# The pointer to the first element, for containers that keep their elements side by side.
FIRSTS = {
    "StdVectorPrinter": lambda value: value["_M_impl"]["_M_start"],
    "StdSpanPrinter": lambda value: value["_M_ptr"],
    "StdInitializerListPrinter": lambda value: value["_M_array"],
}


def counter_of(inner):
    """What tells how many children `inner` lists, or None if only a list of them does."""
    known = COUNTS.get(type(inner).__name__)
    if known is not None or not hasattr(inner, "num_children"):
        return known
    try:
        # One that lists keys and values may count elements only, and the adapter would show half
        # of them. Without the number, the adapter counts.
        if inner.display_hint() == "map":
            return None
    except Exception:  # noqa: BLE001
        pass
    return lambda printer: printer.num_children()


def direct_child(inner):
    """What gives a child of `inner` by its index without those before it, or None."""
    # The children of an optional, a queue and the like are those of what they hold.
    held = getattr(inner, "_visualizer", None)
    if hasattr(held, "child"):
        return held.child
    try:
        first = FIRSTS[type(inner).__name__](inner._val)
        first.fetch_lazy()
    except Exception:  # noqa: BLE001
        return None
    # That of a vector<bool> is an iterator, whose `+` GDB would call in the program.
    if first.type.strip_typedefs().code != gdb.TYPE_CODE_PTR:
        return None
    return lambda index: ("[%d]" % index, (first + index).dereference())


def wrap_printer(inner):
    members = {}
    count = counter_of(inner)

    def number(self):
        """How many children are shown, or None if only a list of them tells. Raises if one row
        with the reason stands for them."""
        if count is None:
            return None
        try:
            result = count(self._inner)
        except (NotShown, gdb.MemoryError, ValueError, OverflowError):
            # Not "unknown": a list of what is no container may have no end.
            raise
        except Exception:  # noqa: BLE001 - a version that keeps its elements in another way
            return None
        if result is None:
            return None
        if result > MAX_CHILDREN:
            # An editor asks for the rows of an array in parts, and for all others at once.
            if not hasattr(self, "display_hint") or self.display_hint() != "array":
                raise NotShown
            return MAX_CHILDREN
        return max(0, result)

    def to_string(self):
        try:
            return self._inner.to_string() if hasattr(self._inner, "to_string") else None
        except Exception as error:  # noqa: BLE001 - every failure of a printer becomes a value
            return error_text(error)

    members["to_string"] = to_string
    if hasattr(inner, "display_hint"):
        def display_hint(self):
            try:
                return self._inner.display_hint()
            except Exception:  # noqa: BLE001
                return None
        members["display_hint"] = display_hint
    if hasattr(inner, "children"):
        def children(self):
            try:
                shown = number(self)  # First: a printer may list all of them at once.
                for item in itertools.islice(self._inner.children(), shown):
                    yield item
            except Exception as error:  # noqa: BLE001
                yield ("<error>", error_text(error))
        members["children"] = children
    if hasattr(inner, "child"):
        def child(self, index):
            try:
                return self._inner.child(index)
            except Exception as error:  # noqa: BLE001
                return ("<error>", error_text(error))
        members["child"] = child
    if count is not None:
        def num_children(self):
            try:
                return number(self)
            except Exception:  # noqa: BLE001
                return 1  # `children` gives the reason.
        members["num_children"] = num_children
    if count is not None and "child" not in members and "children" in members:
        def child(self, index):
            """Reads no further than the adapter asks: a value can be opened whatever it holds."""
            if self._items is None:
                self._items, self._read = self.children(), []
                self._direct = direct_child(self._inner)
            if self._direct is not None:
                return self._direct(index)
            self._read += itertools.islice(self._items, max(0, index + 1 - len(self._read)))
            missing = index + 1 - len(self._read)
            if missing > MAX_MISSING:
                raise gdb.GdbError("not all of its elements can be read")
            return ("<error>", "<error: cannot be read>") if missing > 0 else self._read[index]
        members["child"] = child
        members["_items"] = None
    base = gdb.ValuePrinter if isinstance(inner, getattr(gdb, "ValuePrinter", ())) else object
    kind = type("Safe" + type(inner).__name__, (base,), members)
    wrapped = kind.__new__(kind)
    wrapped._inner = inner
    return wrapped


class SafeLookup:
    """A lookup that keeps the name and the switch of the one that it wraps."""

    def __init__(self, inner):
        object.__setattr__(self, "_inner", inner)

    def __call__(self, value):
        try:
            printer = self._inner(value)
        except Exception:  # noqa: BLE001 - a lookup that fails finds no printer
            return None
        return None if printer is None else wrap_printer(printer)

    def __getattr__(self, name):
        return getattr(object.__getattribute__(self, "_inner"), name)

    def __setattr__(self, name, value):
        setattr(object.__getattribute__(self, "_inner"), name, value)


def wrap_list(printers):
    for index, lookup in enumerate(printers):
        if not isinstance(lookup, SafeLookup):
            printers[index] = SafeLookup(lookup)


def wrap_all(event=None):
    wrap_list(gdb.pretty_printers)
    for space in gdb.progspaces():
        wrap_list(space.pretty_printers)
    for objfile in gdb.objfiles():
        wrap_list(objfile.pretty_printers)


# ---------------------------------------------------------------------------------------------
# The output of commands.


def read_all_output():
    """Makes `gdb.execute` give the output of a command also when it is no text in the code page of
    Windows. GDB's debug adapter selects the thread with a command before it steps and before it
    gives the stack. That prints the source line, and the adapter dropped the request when it could
    not read a comment there. By then the command was run, so it is not run again, and one that
    failed raises another error, which passes."""
    execute = gdb.execute

    def read(*args, **kwargs):
        try:
            return execute(*args, **kwargs)
        except UnicodeDecodeError as error:
            return error.object.decode("utf-8", "replace")  # All of the output.

    gdb.execute = read


# ---------------------------------------------------------------------------------------------
# The room for what GDB writes.

# The room for what GDB writes before any of it is read, about 4,700 breakpoints with a path of 78
# characters. Windows takes the size of a pipe as a wish.
OUTPUT_BYTES = 1 << 20


class OutputLost(HookError):
    """What GDB writes may go nowhere, or stop GDB."""


def put_back(copies, ends, why):
    """Makes the descriptors `ends` what they were when `copies` were made of them. Raises
    OutputLost unless each of them is known to be that again."""
    try:
        is_same = ctypes.WinDLL("kernelbase").CompareObjectHandles
        is_same.argtypes, is_same.restype = [HANDLE, HANDLE], wintypes.BOOL
        for copy, end in zip(copies, ends):
            os.dup2(copy, end, end != ends[0])
        for copy, end in zip(copies, ends):
            if not is_same(msvcrt.get_osfhandle(copy), msvcrt.get_osfhandle(end)):
                raise HookError("descriptor %d is something else" % end)
    except BaseException as error:
        raise OutputLost(
            "the pipe for what GDB writes could be neither replaced (%s) nor put back (%s)"
            % (describe(why), describe(error))) from error


def widen_output():
    """Replaces the pipe for what GDB writes by one with more room. When it raises, the pipe is the
    one that it was, except for OutputLost.

    GDB's debug adapter makes a pipe of 4 KiB of its standard output and error, and a thread of
    Python reads it for the editor. GDB writes a line for each breakpoint, and while it sets those
    of a request that thread hardly ever gets to run: with about 20 of them the pipe was full, and
    GDB waited for ever. So the limit is what GDB writes at once, and beyond this room it can still
    hang. The objects of GDB stay as they are: only what their descriptors stand for is replaced.
    """
    import _winapi
    import threading
    from gdb import dap

    server = dap.server
    # The second name is that of GDB 15 and 16. GDB 14 does not keep it.
    reader = getattr(server, "_child_stream", None) or getattr(server, "child_stream", None)
    if reader is None:
        raise HookError("this GDB has no known pipe for it")
    if threading.active_count() != 1:
        raise HookError("another thread may read the pipe already")
    ends = [reader.fileno(), 1, 2]
    if not all(stat.S_ISFIFO(os.fstat(end).st_mode) for end in ends):
        raise HookError("GDB does not write to a pipe")
    # GDB writes paths as UTF-8, and this reads them in the code page of Windows. One that it could
    # not read ended the thread, and nothing emptied the pipe any more, whatever its size.
    reader.reconfigure(errors="backslashreplace")
    opened = []
    try:
        for end in ends:
            opened.append(os.dup(end))
        handles = list(_winapi.CreatePipe(None, OUTPUT_BYTES))
        try:
            for flags in (os.O_RDONLY, os.O_WRONLY):
                opened.append(msvcrt.open_osfhandle(handles[0], flags))
                del handles[0]
        finally:
            for handle in handles:
                _winapi.CloseHandle(handle)
        read, write = opened[3:]
        gdb.flush()
        try:
            for new, end in zip((read, write, write), ends):
                os.dup2(new, end, end != ends[0])
            # What GDB wrote before, without waiting for more. `os.fstat` tells no size of a pipe.
            waiting = _winapi.PeekNamedPipe(msvcrt.get_osfhandle(opened[0]), 0)[0]
            if waiting:
                os.write(1, os.read(opened[0], waiting))
        except BaseException as error:
            put_back(opened, ends, error)
            raise
    finally:
        for end in opened:
            try:
                os.close(end)
            except OSError:  # Must not take the place of OutputLost.
                pass


def give_room():
    """Without more room GDB works as it always did, so only OutputLost keeps the hook from being
    installed. The user is told: a new version of GDB may keep its pipe in another way."""
    try:
        widen_output()
    except OutputLost:
        raise
    except BaseException as error:  # noqa: BLE001 - see above
        try:
            gdb.write("atc: GDB may hang with many breakpoints: its messages did not get more room "
                      "(%s)\n" % describe(error), gdb.STDERR)
        except BaseException:  # noqa: BLE001
            pass


# ---------------------------------------------------------------------------------------------
# The variables for the screen of atc.


def start_values(launch):
    """Starts `gdb_values.py`, which gets the variables of the program to atc. Its text comes as
    VALUES from the wrapper (`wrap` in `gdb.rs`), and that of `values_core.py`, which it needs as
    `core`, as VALUES_CORE. Both run in spaces of their own: whatever is wrong with them, the check
    above is installed and the program is debugged without them."""
    try:
        import types
        core = types.ModuleType("atc_values_core")
        exec(compile(bytes.fromhex(VALUES_CORE).decode("utf-8"), "atc-values-core", "exec"),
             core.__dict__)
        space = {"__name__": "atc_values", "core": core}
        exec(compile(bytes.fromhex(VALUES).decode("utf-8"), "atc-values", "exec"), space)
        space["start"](
            os.environ[PREFIX + "VIEW_PIPE"], os.environ[PREFIX + "VALUES_PIPE"],
            lambda: launch.passed)
    except BaseException as error:  # noqa: BLE001 - see above
        try:
            gdb.write("atc: no variables are shown: %s\n" % describe(error), gdb.STDERR)
        except BaseException:  # noqa: BLE001
            pass


# ---------------------------------------------------------------------------------------------
# F10 on a loop that is written on one line.


def start_steps():
    """Starts `gdb_step.py`, in a space of its own as the variables. Its text comes as STEPS from the
    wrapper. Without it GDB steps itself, and the program is debugged as before."""
    try:
        space = {"__name__": "atc_steps"}
        exec(compile(bytes.fromhex(STEPS).decode("utf-8"), "atc-steps", "exec"), space)
        space["start"]()
    except BaseException as error:  # noqa: BLE001 - see above
        try:
            gdb.write("atc: F10 on a loop written on one line stays slow: %s\n" % describe(error),
                      gdb.STDERR)
        except BaseException:  # noqa: BLE001
            pass


# ---------------------------------------------------------------------------------------------


def install():
    session = None
    try:
        session = Session(os.environ)
        for name in [name for name in os.environ if name.startswith(PREFIX)]:
            gdb.execute("unset environment %s" % name, to_string=True)
        read_all_output()
        wrap_all()
        gdb.events.new_objfile.connect(wrap_all)
        give_room()
        launch = Launch(session)
        # Pending until the debug adapter loads the program.
        launch.gate = Gate(launch)
        gdb.events.new_thread.connect(launch.created)
        start_values(launch)
        start_steps()
        # The very last step. GDB goes on when it cannot read this file at all, so the command after
        # it ends GDB unless it finds this mark of the request (`INSTALLED` in `gdb.rs`).
        setattr(gdb, MARK, session.nonce)
        return launch
    except BaseException as error:
        if session is not None:
            try:
                session.publish(
                    "failed", message="the launch hook of GDB could not be installed: %s"
                    % describe(error), launched=False, process=None, pid=None)
            except BaseException:  # noqa: BLE001
                pass
        raise


LAUNCH = install()
