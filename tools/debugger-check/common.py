"""Shared parts of the debugger checks: an isolated Contest, the `atc` command under test,
processes, and a stand-in for the editor that speaks the debug protocol.

Everything lives in one new temporary directory. The state and configuration of the user's atc are
not used. What keeps a VS Code of `vscode.py` apart from the user's, and what does not, is in README.md.
A process is only ended, paused, or signalled when the system proves that it is of this run: on
Windows it is in the job of the run (`winproc.py`), on macOS it is a child that the run still holds
(`macproc.py`). `Watcher` only chooses among processes. Whatever is not proven is refused
(`ownership.py`), and the files of the run then stay.
"""
import contextlib
import json
import os
import queue
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time

from ownership import NotOwned

WINDOWS = os.name == "nt"
if WINDOWS:
    import winproc
else:
    import macproc

HERE = os.path.dirname(os.path.abspath(__file__))
REPOSITORY = os.path.normpath(os.path.join(HERE, "..", ".."))
EXTENSION = os.path.join(REPOSITORY, "extensions", "vscode")
LIMIT = 40
# The version of the files that atc and the extension exchange (`src/debugger/bridge.rs`).
PROTOCOL = 2


class CheckError(Exception):
    pass


class Inconclusive(CheckError):
    """A check that saw nothing wrong, but could not tell all that it was to tell (判定不能). It is
    reported apart, and never counted as passed."""


def expect(condition, message, *details):
    if not condition:
        raise CheckError(" ".join([message, *map(repr, details)]))


def until(what, poll, limit=LIMIT, interval=0.02):
    deadline = time.monotonic() + limit
    while True:
        value = poll()
        if value:
            return value
        if time.monotonic() > deadline:
            raise CheckError("timed out after %ds: %s" % (limit, what))
        time.sleep(interval)


# ---------------------------------------------------------------- processes

def processes():
    """{(pid, start time): (parent, command, whether it has ended)} of the process table."""
    return winproc.table() if WINDOWS else macproc.table()


class Watcher:
    """Remembers every descendant of the processes this run started. A process that has ended
    but is still in the process table (a zombie) is not running, and is counted apart.

    It is worked out from the process table, so it chooses which process a check means and shows what
    is left, but proves nothing: what is ended or signalled is proven apart (`kill_all_but`)."""

    # Seconds that processes which the run may not end get to end by themselves.
    SETTLE = 10

    def __init__(self):
        self.roots = set()
        # On Windows a number names a process only together with its start time.
        self.root_keys = set()
        self.seen = {}
        # Whether a process may have been started that was not added yet (`launch`).
        self.launching = False
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def launch(self, *arguments, **options):
        """Starts a process (`subprocess.Popen`) of this run, and remembers it. When something ends
        this on the way (Ctrl+C), `launching` stays, and `Place.close` keeps the place."""
        self.launching = True
        try:
            process = subprocess.Popen(*arguments, **options)
        except OSError:
            self.launching = False  # No process was made.
            raise
        self.add(process.pid)
        if not WINDOWS:
            macproc.hold(process)
        self.launching = False
        return process

    def add(self, pid):
        with self.lock:
            self.roots.add(pid)
            if WINDOWS:
                # The caller still holds the process, so its number is not used again yet.
                self.root_keys.add((pid, winproc.start_of(pid)))

    def look(self):
        table = processes()
        if WINDOWS:
            return self._look_windows(table)
        with self.lock:
            known = {pid for pid, _ in self.seen} | self.roots
            found = True
            while found:
                found = False
                for (pid, start), (parent, command, _) in table.items():
                    if (parent in known or pid in self.roots) and (pid, start) not in self.seen:
                        self.seen[pid, start] = command
                        known.add(pid)
                        found = True
        return table

    def _look_windows(self, table):
        """A process is a descendant when its parent is one, started no later than it, and no other
        running process took the parent's number in between: numbers are used again on Windows,
        and a process keeps the number of its parent after the parent has ended."""
        holders = {}
        for pid, start in table:
            holders.setdefault(pid, []).append(start)
        with self.lock:
            found = True
            while found:
                found = False
                starts = {}
                for pid, start in list(self.seen) + list(self.root_keys):
                    starts.setdefault(pid, []).append(start)
                for (pid, start), (parent, command, _) in table.items():
                    key = pid, start
                    if key in self.seen:
                        continue
                    child = any(known <= start and not any(known < other <= start for other in holders.get(parent, ()))
                                for known in starts.get(parent, ()))
                    if key in self.root_keys or child:
                        self.seen[key] = command
                        found = True
        return table

    def _run(self):
        while not self.stopped.wait(0.1):
            self.look()

    def alive(self, pattern=""):
        table = self.look()
        with self.lock:
            return {key: table[key][1] for key in self.seen
                    if key in table and not table[key][2] and re.search(pattern, table[key][1])}

    def zombies(self):
        """Ended processes of this run that nobody will wait for any more. Windows keeps none."""
        if WINDOWS:
            return {}
        table = self.look()
        with self.lock:
            return {key: self.seen[key] for key in self.seen if key in table and table[key][2] and table[key][0] == 1}

    def key(self, pattern, limit=LIMIT):
        """(number, start time) of the only running process of this run whose command matches."""
        found = until("a process that matches %r" % pattern, lambda: self.alive(pattern), limit)
        expect(len(found) == 1, "expected one process", pattern, found)
        return next(iter(found))

    def recorded(self, pid):
        """(number, start time) of the running process of this run whose number a file of atc or the
        extension holds. The file may be old or wrong: a number that this run did not see is refused."""
        found = [key for key in self.alive() if type(pid) is int and key[0] == pid]
        expect(len(found) == 1, "a file names a process that is not a running one of this run", pid)
        return found[0]

    def kill_all(self):
        return self.kill_all_but()

    def kill_all_but(self, *spared):
        """Ends every running process of this run, or none. Each is proven to be of the run first, by
        the system and not by this class (`winproc.terminate_all`, `macproc.signal_all`). While one is
        not, nothing is ended: it gets `SETTLE` seconds to end by itself, then NotOwned is raised.
        Returns those that are of the run but could not be ended."""
        deadline = time.monotonic() + self.SETTLE
        while True:
            keys = [key for key in self.alive() if key[0] not in spared]
            try:
                return winproc.terminate_all(keys) if WINDOWS else macproc.signal_all(keys, signal.SIGKILL)
            except NotOwned:
                if time.monotonic() > deadline:
                    raise
            time.sleep(0.2)

    def close(self):
        self.stopped.set()
        self.thread.join()


# ---------------------------------------------------------------- the place

PROBLEMS = {"A": "sum.cpp", "B": "spawn.cpp", "C": "flood.cpp"}
SAMPLES = {
    "A": ["3\n10 20 30\nrest of it\n", "2\r\n1 2"],
    "B": ["stay\n", "leave\n", "exit\n"],
    "C": ["forever\n", "once\n"],
}
if WINDOWS:
    PROBLEMS = {**PROBLEMS, "B": "spawn_windows.cpp", "D": "crash.cpp", "E": "spin.cpp"}
    SAMPLES = {**SAMPLES, "D": ["abort\n", "null\n"], "E": ["quiet\n"]}


# Why a place stays whose processes could not all be ended, or in which an operation on a process was
# refused (`Place.held`).
UNENDED = "the processes that were not ended"
REFUSAL = "an operation on a process that was refused"


class Place:
    """A Workspace with one Contest, and the state and configuration directories of one run."""

    def __init__(self, atc, flags=None, compiler=None):
        self.atc = os.path.realpath(atc)
        # Set by a check whose session could not be confirmed to have ended: its files stay until
        # the system restarts (INVARIANTS.md 12).
        self.keep = False
        # Why else the place stays for a person to look at (a violation), however the check ends.
        self.held = []
        # Why processes of the run were not ended when it was closed, or None.
        self.unended = None
        self.root = os.path.realpath(tempfile.mkdtemp(prefix="adc-"))
        # GDB and the compiler get only ASCII paths on Windows (DBG1_WINDOWS_SPEC.md 16.5).
        self.workspace = os.path.join(self.root, "work space" if WINDOWS else "work 日本語")
        self.contest = os.path.join(self.workspace, "abc001")
        self.state = os.path.join(self.root, "state", "atc", "debugger")
        self.watcher = Watcher()
        self.closers = []
        os.makedirs(os.path.join(self.contest, ".atc"))
        os.makedirs(os.path.join(self.root, "home"))
        lines = ['version = 1', 'contest_id = "abc001"']
        for index, source in PROBLEMS.items():
            task = "abc001_" + index.lower()
            lines += ["[[problems]]", 'index = "%s"' % index, 'title = "%s"' % index, 'task_id = "%s"' % task,
                      'url = "https://atcoder.jp/contests/abc001/tasks/%s"' % task,
                      "sample_count = %d" % len(SAMPLES[index])]
            self.write_source(index + ".cpp", source)
            tests = os.path.join(self.contest, "tests", index)
            os.makedirs(tests)
            for number, text in enumerate(SAMPLES[index], 1):
                self.write(os.path.join(tests, "sample-%d.in" % number), text)
                self.write(os.path.join(tests, "sample-%d.out" % number), "0\n")
        self.write(os.path.join(self.contest, ".atc", "contest.toml"), "\n".join(lines) + "\n")
        self.configure(flags, compiler)

    def write(self, path, text):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="") as file:
            file.write(text)

    def write_source(self, name, source="sum.cpp"):
        with open(os.path.join(HERE, "sources", source), encoding="utf-8") as file:
            text = file.read().replace("SOURCE_NAME", json.dumps(name))
        self.write(os.path.join(self.contest, name), text)
        return os.path.join(self.contest, name)

    def configure(self, flags=None, compiler=None):
        lines = ["[runner]"]
        if flags is not None:
            lines.append("cpp_flags = %s" % json.dumps(flags))
        if compiler is not None:
            lines.append("cpp_compiler = %s" % json.dumps(compiler))
        self.write(os.path.join(self.root, "config", "atc", "config.toml"), "\n".join(lines) + "\n")

    def environment(self, **extra):
        if WINDOWS:
            # atc keeps its debugger state under %LOCALAPPDATA% and its configuration under %APPDATA%.
            kept = {name: value for name, value in os.environ.items() if not name.upper().startswith("ATC_")}
            return {**kept, "LOCALAPPDATA": os.path.join(self.root, "state"),
                    "APPDATA": os.path.join(self.root, "config"), **extra}
        kept = {name: value for name, value in os.environ.items() if not name.startswith(("XDG_", "ATC_"))}
        return {**kept, "XDG_STATE_HOME": os.path.join(self.root, "state"),
                "XDG_CONFIG_HOME": os.path.join(self.root, "config"),
                "XDG_CACHE_HOME": os.path.join(self.root, "cache"), **extra}

    def start(self, problem="A", sample=1, source=None, read=True, **environment):
        arguments = ["debugger", "start", problem, "--sample", str(sample)]
        if source:
            arguments += ["--source", source]
        return Cli(self, arguments, read, environment)

    def sessions(self):
        path = os.path.join(self.state, "sessions")
        return sorted(os.listdir(path)) if os.path.isdir(path) else []

    def expect_nothing_left(self, files=True, pattern="", zombies=0):
        """No process runs, and exactly `zombies` ended ones stay in the process table."""
        until("every process of the run to end (left: %s)" % list(self.watcher.alive(pattern).values()),
              lambda: not self.watcher.alive(pattern), 15)
        with contextlib.suppress(CheckError):  # launchd takes a moment for the ordinary ones.
            until("the zombies", lambda: len(self.watcher.zombies()) == zombies, 3)
        expect(len(self.watcher.zombies()) == zombies, "zombies", zombies, self.watcher.zombies())
        if files:
            expect(self.sessions() == [], "session files were left", self.sessions())
            partial = os.path.join(self.state, "partial")
            expect(not os.path.isdir(partial) or os.listdir(partial) == [], "a removal was not finished")
            expect(os.listdir(os.path.join(self.state, "requests")) == [], "a request was left")
            # macOS keeps a record of every session until it is removed (DBG2_DESIGN.md 8.2).
            live = os.path.join(self.state, "live")
            expect(not os.path.isdir(live) or os.listdir(live) == [], "a session record was left", live)

    def hold(self, reason):
        """Keeps the files for a person to look at, however the check ends."""
        if reason not in self.held:
            self.held.append(reason)

    def end_processes(self):
        """Ends what of the run still runs. When that is refused or fails, `unended` says why, and the
        place stays: something may still use it."""
        reasons = []
        try:
            left = self.watcher.kill_all()
            if left:
                reasons.append("the system did not end process(es) %s" % ", ".join(str(pid) for pid, _ in left))
        except NotOwned as error:
            reasons.append(str(error))
        except Exception as error:  # noqa: BLE001 - whatever it is, what runs is not known then
            reasons.append("what of the run still runs is not known: %s" % type(error).__name__)
        if self.watcher.launching:
            reasons.append("a process may have been started that the run does not know")
        if reasons:
            self.unended = "; ".join(reasons)
            self.hold(UNENDED)
            print("warning: processes that the run started may still run: " + self.unended, flush=True)

    def close(self):
        """Ends what is left of the run and removes its files, unless they have to stay. This runs in a
        `finally`: a process that cannot be ended is told and kept in `unended`, never raised, so that
        it does not take the place of what ends the check (its failure, or Ctrl+C)."""
        ended = False
        try:
            if not WINDOWS:
                with contextlib.suppress(Exception):
                    macproc.continue_held()
            for close in reversed(self.closers):
                with contextlib.suppress(Exception):
                    close()
            self.end_processes()
            ended = True
        finally:
            self.watcher.close()
            if not ended:  # Ctrl+C meanwhile.
                print("kept, as the end of the run was interrupted and processes of it may still run: " + self.root,
                      flush=True)
        if self.keep:
            print("kept until the system restarts: " + self.root, flush=True)
        if self.held:
            # An end that could not be confirmed comes first: then the place waits for the restart too.
            print("%s for %s: %s" % ("also kept" if self.keep else "kept", "; ".join(self.held), self.root), flush=True)
        if not self.keep and not self.held:
            shutil.rmtree(self.root, ignore_errors=True)


def marker(path, name):
    with open(path, encoding="utf-8") as file:
        for number, line in enumerate(file, 1):
            if "BP:" + name in line:
                return number
    raise CheckError("no marker " + name)


class Cli:
    """`atc debugger start` with what it printed."""

    def __init__(self, place, arguments, read=True, environment=None):
        # On Windows, Ctrl+Break reaches only a group of its own (`signal`).
        flags = subprocess.CREATE_NEW_PROCESS_GROUP if WINDOWS else 0
        self.process = place.watcher.launch([place.atc, *arguments], cwd=place.contest, stdin=subprocess.DEVNULL,
                                            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                            env=place.environment(**(environment or {})), creationflags=flags)
        self.started = time.monotonic()
        # When each piece of the output came, to measure how long things took.
        self.arrivals = []
        self.out, self.err = bytearray(), bytearray()
        self.readers = [threading.Thread(target=self._read, args=item, daemon=True) for item in
                        ((self.process.stdout, self.out), (self.process.stderr, self.err))]
        if read:
            self.read()

    def read(self):
        for reader in self.readers:
            reader.start()

    def _read(self, stream, into):
        while chunk := os.read(stream.fileno(), 65536):
            into.extend(chunk)
            self.arrivals.append((time.monotonic(), id(into), len(into)))

    def when(self, text):
        """When `text` had come completely in stdout or stderr, or None."""
        for into in (self.out, self.err):
            position = bytes(into).find(text.encode("utf-8"))
            if position >= 0:
                end = position + len(text.encode("utf-8"))
                return next(at for at, stream, length in self.arrivals if stream == id(into) and length >= end)
        return None

    def stdout(self):
        return bytes(self.out).decode("utf-8")

    def stderr(self):
        return bytes(self.err).decode("utf-8")

    def wait_for(self, text, limit=LIMIT):
        def poll():
            if text in self.stderr() or text in self.stdout():
                return True
            if self.process.poll() is not None and not any(reader.is_alive() for reader in self.readers):
                raise CheckError("atc ended without %r: %s" % (text, self.stderr()))
            return False

        until("output %r (got %r)" % (text, self.stderr()[-400:]), poll, limit)

    def signal(self, number=None):
        """Ctrl+C on macOS. On Windows Ctrl+Break, which atc takes for an interrupt as well."""
        if number is None:
            number = signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT
        self.process.send_signal(number)

    def finish(self, limit=LIMIT):
        try:
            code = self.process.wait(limit)
        except subprocess.TimeoutExpired:
            raise CheckError("atc did not end: " + self.stderr()) from None
        for reader in self.readers:
            if reader.is_alive():
                reader.join(10)
        return code


# ---------------------------------------------------------------- the editor stand-in

class Window:
    """Plays the editor for one session: the same files, adapter host, and configuration as
    the extension, and debug protocol requests in the order VS Code sends them."""

    def __init__(self, place, cli, obeys_stop=True, start=True, instance="check-1"):
        self.place, self.cli, self.instance = place, cli, instance
        self.notices = 0
        # Adapters started for the session so far, as the extension counts them, and the
        # Restarts that the current one handled itself.
        self.starts = 0
        self.restarts = 0
        self.obeys_stop = obeys_stop
        register(place, instance)
        self.session = self.directory = self.adapter = None
        self.breakpoints = {}
        self.messages = []
        self.responses = {}
        self.changed = threading.Condition()
        self.sequence = 0
        self.ended = False
        self.disconnected = False
        place.closers.append(self.close)
        if start:
            self.receive()

    def receive(self):
        requests = os.path.join(self.place.state, "requests")
        name = until("the request", lambda: [n for n in os.listdir(requests) if n.endswith(".json") and n[0] != "."]
                     or self._atc_failed())[0]
        self.session = name[:-5]
        self.directory = os.path.join(self.place.state, "sessions", self.session)
        with open(os.path.join(requests, name), encoding="utf-8") as file:
            self.request_file = json.load(file)

    def _atc_failed(self):
        if self.cli and self.cli.process.poll() is not None:
            raise CheckError("atc ended: " + self.cli.stderr())

    def check(self):
        result = subprocess.run([self.place.atc, "debugger", "check", "--session", self.session], timeout=20,
                                capture_output=True, text=True, env=self.place.environment())
        return json.loads(result.stdout)

    def described(self):
        """What the extension gives VS Code for this request (`extensions/vscode/lib/adapters.js`):
        the launch configuration and where the adapter host runs."""
        script = ("const [extension, request, directory] = process.argv.slice(1); const value = JSON.parse(request);"
                  "const adapters = require(extension + '/lib/adapters.js');"
                  "const place = { session: value.session, sessionDirectory: directory,"
                  " contestDirectory: value.contestDirectory, shownDirectory: value.contestDirectory };"
                  "console.log(JSON.stringify({ configuration: adapters.configuration(value, place),"
                  " hostDirectory: adapters.hostDirectory(value.adapter, place) }));")
        result = subprocess.run(["node", "-e", script, EXTENSION, json.dumps(self.request_file), self.directory],
                                capture_output=True, text=True, check=True, timeout=20)
        return json.loads(result.stdout)

    def claim(self):
        publish(os.path.join(self.directory, "claim.json"), {"session": self.session, "instance": self.instance})

    def notice(self, event, **details):
        self.notices += 1
        with contextlib.suppress(FileNotFoundError):  # The session is over.
            publish(os.path.join(self.directory, "status", "%d.json" % self.notices),
                    {"start": self.starts, "event": event, **details})

    def configuration(self):
        return self.described()["configuration"]

    def start_host(self, atc=None, **environment):
        self.starts += 1
        self.restarts = 0
        self.adapter = self.place.watcher.launch(
            [atc or self.place.atc, "debugger", "adapter-host", "--session", self.session, "--instance", self.instance,
             "--start", str(self.starts)],
            cwd=self.described()["hostDirectory"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            env=self.place.environment(**environment))
        threading.Thread(target=self._read_messages, daemon=True).start()
        threading.Thread(target=self._obey, daemon=True).start()

    def launch(self, breakpoints=()):
        """Claims the request and starts the program. `breakpoints`: (path, line) pairs."""
        self.claim()
        self.start_host()
        self.launch_program(breakpoints)

    def launch_program(self, breakpoints=()):
        self.request("initialize", {"clientID": "vscode", "adapterID": "atc", "pathFormat": "path",
                                    "linesStartAt1": True, "columnsStartAt1": True, "supportsVariableType": True,
                                    "supportsRunInTerminalRequest": True, "supportsMemoryReferences": True})
        self.launch_sequence = self.send("launch", self.configuration())
        until("the initialized event", lambda: self.events("initialized") or self.ended, 70)
        for path, line in breakpoints:
            answer = self.request("setBreakpoints", {"source": {"path": path}, "breakpoints": [{"line": line}]})
            self.breakpoints[path, line] = answer["body"]["breakpoints"][0]
        self.send("configurationDone", {})

    # debug protocol

    def send(self, command, arguments):
        with self.changed:
            self.sequence += 1
            data = json.dumps({"seq": self.sequence, "type": "request", "command": command,
                               "arguments": arguments}).encode("utf-8")
            with contextlib.suppress(BrokenPipeError, ValueError):
                self.adapter.stdin.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
                self.adapter.stdin.flush()
            return self.sequence

    def answer(self, sequence, limit=LIMIT):
        until("the answer to request %d" % sequence, lambda: sequence in self.responses or self.ended, limit)
        expect(sequence in self.responses, "the adapter ended without an answer")
        return self.responses[sequence]

    def request(self, command, arguments, limit=LIMIT):
        answer = self.answer(self.send(command, arguments), limit)
        expect(answer["success"], "request failed", command, answer.get("message"))
        return answer

    def _read_messages(self):
        stream = self.adapter.stdout
        with contextlib.suppress(OSError, ValueError):
            while header := stream.readline():
                length = int(header.split(b":")[1])
                stream.readline()
                message = json.loads(stream.read(length))
                if message["type"] == "response":
                    self.responses[message["request_seq"]] = message
                else:
                    if message.get("event") == "exited":
                        self.notice("exited", restarts=self.restarts, exitCode=message["body"]["exitCode"])
                    self.messages.append(message)
                    if message.get("event") == "terminated":
                        threading.Thread(target=self.disconnect, daemon=True).start()
        self.ended = True
        if not self.disconnected:
            self.disconnected = True
            self.notice("ended")

    def _obey(self):
        while not self.ended:
            if self.obeys_stop and os.path.exists(os.path.join(self.directory, "stop.json")):
                self.disconnect()
                return
            time.sleep(0.2)

    def disconnect(self):
        if not self.disconnected:
            self.disconnected = True
            self.notice("disconnecting")
            self.send("disconnect", {"restart": False, "terminateDebuggee": True})

    def events(self, name):
        return [message["body"] if "body" in message else {} for message in self.messages
                if message.get("event") == name]

    def wait_stop(self, count, limit=LIMIT):
        until("stop %d" % count, lambda: len(self.events("stopped")) >= count or self.ended, limit)
        stops = self.events("stopped")
        expect(len(stops) >= count, "the adapter ended first", self.output())
        return stops[count - 1]["threadId"]

    def output(self):
        return "".join(event.get("output", "") for event in self.events("output"))

    def top_frame(self, thread):
        answer = self.request("stackTrace", {"threadId": thread, "startFrame": 0, "levels": 1})
        return answer["body"]["stackFrames"][0]

    def line(self, thread):
        return self.top_frame(thread)["line"]

    def locals(self, thread):
        scopes = self.request("scopes", {"frameId": self.top_frame(thread)["id"]})["body"]["scopes"]
        return self.children(scopes[0]["variablesReference"])

    def children(self, reference):
        answer = self.request("variables", {"variablesReference": reference})
        return {variable["name"]: variable for variable in answer["body"]["variables"]}

    def restart(self, wait=True):
        self.restarts += 1
        self.notice("restartRequested", restarts=self.restarts)
        sequence = self.send("restart", {"arguments": self.configuration()})
        return self.answer(sequence) if wait else sequence

    def close(self):
        if self.adapter:
            with contextlib.suppress(OSError):
                self.adapter.stdin.close()
            with contextlib.suppress(subprocess.TimeoutExpired):
                self.adapter.wait(10)


# ---------------------------------------------------------------- watching a session from outside

# At most this much of a session file is read. atc itself reads at most 64 KiB (`store.rs`).
READ_LIMIT = 1 << 20


def read_json(path, during=None):
    """The JSON value in the file `path`. On Windows through a handle that lets atc and the
    extension remove the file meanwhile (`winproc.read_shared`): with Python's `open`, atc's removal
    of a notice that a check was reading failed (P1_NOTICE_REMOVAL_DESIGN.md 3.5). `during` is called
    while the file is open (for tests). Raises OSError when the file cannot be read, ValueError when
    it holds no JSON."""
    if WINDOWS:
        data = winproc.read_shared(path, READ_LIMIT, during)
    else:
        with open(path, "rb") as file:
            if during:
                during()
            data = file.read(READ_LIMIT + 1)
    if len(data) > READ_LIMIT:
        raise ValueError("larger than %d bytes" % READ_LIMIT)
    return json.loads(data.decode("utf-8"))


def failure_of(error):
    """A short name for an error of the system, to count them by kind."""
    code = getattr(error, "winerror", None) or getattr(error, "errno", None)
    return "%s %s" % (type(error).__name__, code) if code is not None else type(error).__name__


class SessionObserver:
    """Watches the files of every session in a state directory from outside, in a thread of its
    own: when each file of a session directory, `adapters/`, `gen/`, and `status/` appeared and went,
    how it went, and what it held. atc is not changed for it.

    A time is an interval of `clock`: a change happened after the start of the last look that listed
    that directory without seeing it, and before the end of the first look that saw it. A file that
    was there when the observation began appeared at an unknown time (`None`). Only a listing that
    succeeded counts: a directory that cannot be listed for a moment changes nothing that was seen,
    so a failed listing is never taken for a removal. A file that is no longer listed while its
    directory still is went `alone`; everything under a directory that went goes `with the
    directory` (atc moves a session away as a whole, `store.rs` `discard`). Two changes whose
    intervals overlap or touch cannot be put in order, and what was there for less than a look can
    be missed altogether: `order` and `classify_stop` say so (判定不能) rather than guess. The owner
    looks every 20 ms; that alone orders nothing.

    Each JSON file is read once it is seen, again on each look until that succeeds, and how the last
    try ended is kept (`read`): "ok", "gone before it was read", "unreadable: <error>", or "not
    JSON". What could not be read is never taken for anything. On Windows the files are read so that
    atc can still remove them (`read_json`); a listing or a read can still keep atc from moving the
    session directory away for a moment, which atc tries again (`store.rs` `retries`).

    A look that fails is counted (`failures`), and the next one goes on. `start=False` and `look()`
    let tests make every look themselves, with their own `listdir`, `read`, and `clock`."""

    PARTS = ("", "adapters", "gen", "status")
    # Reads of one file that does not become readable are given up after this many tries.
    TRIES = 100

    def __init__(self, state, interval=0.002, start=True, listdir=os.listdir, read=read_json, clock=time.monotonic):
        self.sessions = os.path.join(state, "sessions")
        self.interval = interval
        self.listdir, self.reader, self.clock = listdir, read, clock
        self.entries = {}
        # What is there now, by name, and when each directory was last listed.
        self._present = {}
        self._listed = {}
        self._previous = None
        self.looks = 0
        self.longest = 0.0
        self.failures = {"listing": {}, "reading": {}, "looks": 0}
        self.errors = []
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.started = start
        if start:
            self.thread.start()

    # the directories

    def _listing(self, path):
        try:
            return {name for name in self.listdir(path) if not name.startswith(".") and not name.endswith(".tmp")}
        except OSError as error:
            return error

    def _list(self):
        """{directory: its names, or the error of its listing}. "" is `sessions/`; "<s>" a session,
        "<s>/gen" one of its parts. The parts of a session are listed only while `sessions/` shows it."""
        listings = {"": self._listing(self.sessions)}
        if isinstance(listings[""], set):
            for session in sorted(listings[""]):
                for part in self.PARTS:
                    listings["/".join(filter(None, (session, part)))] = \
                        self._listing(os.path.join(self.sessions, session, part))
        return listings

    @staticmethod
    def _name(directory, name):
        """The name of an entry: "<s>/" for a session, else its path below `sessions/`."""
        return name + "/" if directory == "" else directory + "/" + name

    @staticmethod
    def _directory(name):
        """The directory that lists the entry `name` (`_list`)."""
        return "" if name.endswith("/") else name.rsplit("/", 1)[0]

    def _lower(self, directory):
        """The earliest time at which a file that this look finds in `directory` can have appeared."""
        if directory in self._listed:
            return self._listed[directory]
        # Listed for the first time: nothing of it was there before the directory itself.
        if directory == "":
            return None
        owner = self._present.get(directory + "/" if "/" not in directory else directory)
        if owner is None and "/" in directory:
            owner = self._present.get(directory.split("/", 1)[0] + "/")
        return owner["appeared"][0] if owner else None

    def _gone(self, name, ended, how):
        entry = self._present.pop(name, None)
        if entry is not None:
            entry["gone"] = (entry["_seen"], ended)
            entry["removed"] = how
        if how == "alone":
            # What it held went with it, and its directories are no longer listed.
            prefix = name if name.endswith("/") else name + "/"
            for child in [child for child in self._present if child.startswith(prefix)]:
                self._gone(child, ended, "with the directory")
            directory = name[:-1] if name.endswith("/") else name
            for listed in [listed for listed in self._listed if listed == directory or listed.startswith(prefix)]:
                del self._listed[listed]

    def _take(self, listings, began, ended):
        for directory, listing in listings.items():
            if isinstance(listing, OSError):
                kind = failure_of(listing)
                self.failures["listing"][kind] = self.failures["listing"].get(kind, 0) + 1
                continue
            lower = self._lower(directory)
            names = {self._name(directory, name) for name in listing}
            here = {name for name in self._present if self._directory(name) == directory}
            for name in sorted(names - here):
                entry = {"appeared": (lower, ended), "gone": None, "removed": None, "content": None, "read": None,
                         "tries": 0, "_seen": began}
                self.entries.setdefault(name, []).append(entry)
                self._present[name] = entry
            for name in sorted(here - names):
                self._gone(name, ended, "alone")
            for name in names & here:
                self._present[name]["_seen"] = began
            self._listed[directory] = began

    # the files

    def read(self, path, during=None):
        return self.reader(path, during) if during else self.reader(path)

    def _read_new(self):
        for name, entry in list(self._present.items()):
            if not name.endswith(".json") or entry["read"] == "ok" or entry["tries"] >= self.TRIES:
                continue
            entry["tries"] += 1
            try:
                entry["content"] = self.read(os.path.join(self.sessions, *name.split("/")))
                entry["read"] = "ok"
                continue
            except FileNotFoundError as error:
                entry["read"], kind = "gone before it was read", failure_of(error)
            except OSError as error:
                kind = failure_of(error)
                entry["read"] = "unreadable: " + kind
            except ValueError:
                entry["read"] = kind = "not JSON"
            self.failures["reading"][kind] = self.failures["reading"].get(kind, 0) + 1

    # the looks

    def look(self):
        """One look at every session: what appeared, what went, and what the new files hold."""
        began = self.clock()
        listings = self._list()
        ended = self.clock()
        with self.lock:
            self.looks += 1
            if self._previous is not None:
                self.longest = max(self.longest, ended - self._previous)
            self._previous = began
            self._take(listings, began, ended)
            self._read_new()

    def _run(self):
        while not self.stopped.is_set():
            try:
                self.look()
            except Exception as error:  # noqa: BLE001 - one look that fails does not end the observation
                with self.lock:
                    self.failures["looks"] += 1
                    if len(self.errors) < 10:
                        self.errors.append(repr(error))
            time.sleep(self.interval)

    # what was seen

    def of(self, session):
        """{name within the session: [entries]} of one session ("" for the session directory itself),
        or {} for none."""
        if session is None:
            return {}
        with self.lock:
            return {name[len(session) + 1:]: [{key: value for key, value in entry.items() if key[0] != "_"}
                                               for entry in entries]
                    for name, entries in self.entries.items() if name.startswith(session + "/")}

    def latest(self):
        """The session that was seen to appear last, or None."""
        with self.lock:
            names = [(entries[0]["appeared"][1], name[:-1]) for name, entries in self.entries.items()
                     if name.endswith("/")]
        return max(names)[1] if names else None

    def mark(self):
        """The sessions seen so far: `since` tells the ones that come after."""
        with self.lock:
            return frozenset(name[:-1] for name in self.entries if name.endswith("/"))

    def since(self, mark):
        """The sessions first seen after `mark`, in the order they appeared."""
        with self.lock:
            found = [(entries[0]["appeared"][1], name[:-1]) for name, entries in self.entries.items()
                     if name.endswith("/") and name[:-1] not in mark]
        return [name for _, name in sorted(found)]

    def stats(self):
        with self.lock:
            return {"looks": self.looks, "longest look (ms)": round(self.longest * 1000, 1),
                    "listing failures": dict(self.failures["listing"]),
                    "reading failures": dict(self.failures["reading"]),
                    "failed looks": self.failures["looks"], "errors": list(self.errors),
                    "observing": self.thread.is_alive()}

    def close(self):
        self.stopped.set()
        if self.started:
            self.thread.join()


def order(first, second):
    """Whether the change at interval `first` came before the one at `second`: True, False, or None
    when that cannot be told: the intervals overlap or only touch, a bound is unknown (`None`), or a
    change was not seen at all."""
    if not first or not second:
        return None
    if first[1] is not None and second[0] is not None and first[1] < second[0]:
        return True
    if second[1] is not None and first[0] is not None and second[1] < first[0]:
        return False
    return None


# ---------------------------------------------------------------- how a Stop and the start were ordered

STOP_FIRST, GO_FIRST, VIOLATION, UNDECIDED = "stop first", "go first", "violation", "判定不能"
NOTICE = re.compile(r"status/(\d+)\.json")
GO = re.compile(r"gen/(\d+)\.go\.json")
GENERATION = re.compile(r"gen/(\d+)\.\w+\.json")
STARTED = re.compile(r"adapters/(\d+)\.started\.json")


def was_read(entry):
    """Whether the content of a file is known: an entry of an older record has no `read`."""
    return entry.get("read") == "ok" if "read" in entry else entry.get("content") is not None


def event_of(entry):
    """The event of a notice that was read, or None."""
    content = entry.get("content")
    return content.get("event") if was_read(entry) and isinstance(content, dict) else None


def stop_of(entry):
    """The adapter (the extension's `start`) of a notice of disconnecting, or None for any other
    notice. atc takes a notice without a valid `start` for none (`bridge.rs` `EditorNotice`)."""
    start = entry["content"].get("start") if event_of(entry) == "disconnecting" else None
    return start if type(start) is int and start >= 0 else None


def runs_in_output(stdout, stderr):
    """{run: what atc's output shows of it}: "run N started (process", and the program's own output,
    which atc prefixes with "[N:out]" and "[N:err]" (`commands/debugger.rs`)."""
    shown = {}
    for run in re.findall(r"run (\d+) started \(process", stderr):
        shown.setdefault(int(run), []).append("its start")
    for run in sorted({int(run) for text in (stdout, stderr) for run in re.findall(r"\[(\d+):(?:out|err)\]", text)}):
        shown.setdefault(run, []).append("output of its program")
    return {run: sorted(set(what), key=what.index) for run, what in shown.items()}


def classify_stop(files, stdout=None, stderr=None):
    """How the Stop of a session was ordered with the start of its program, from what
    `SessionObserver.of` saw and what atc printed: ("stop first" | "go first" | "violation" |
    "判定不能", why). `judge_stop` gives the basis too."""
    judged = judge_stop(files, stdout, stderr)
    return judged["result"], judged["reason"]


def judge_stop(files, stdout=None, stderr=None):
    """What the protocol lets the files prove (DBG3_C_WINDOWS_TOOLS.md 4):

    - The extension writes `status/<n>.json` in the order of `n`, each complete, before the request
      reaches the adapter (`receiver.js`, `protocol.js`). A notice of disconnecting is the Stop of the
      adapter that its `start` names.
    - atc removes a notice only after it has read it (`bridge.rs` `NoticeReader`), and in the look in
      which it read a disconnecting, it lets no program of that adapter run any more, before it looks
      at the launch hook's records (`owner.rs` `collect`, DBG2_DESIGN.md 17.3). It may remove the
      notice later than it read it (P-1), but never before; a session goes away as a whole only after
      its end. atc removes no `gen/` file while the session exists.
    - `go` is published complete, and atc prints "run <n> started" only once it published a `go` with
      `proceed: true` for run n (DBG2_DESIGN.md 17.4). The `go` of run n belongs to the adapter that
      asked for run n (`gen/<n>.request.json`, `adapters/<a>.started.json`).

    So for each `go` with `proceed: true` and the notices of disconnecting of its adapter:

    - violation: one of them was removed by itself clearly before the `go` appeared;
    - go first: the `go` appeared clearly before the first of them appeared, and every notice before
      that one was seen, and was read or appeared after the `go`;
    - 判定不能: anything else, among them a `go` between the appearance and the removal of the notice
      (atc may have read it in between), intervals that overlap or touch, a notice that was never
      seen removed, a notice or `go` that was not read or not seen, and an adapter that is unknown.

    A violation is told before anything that is 判定不能, and needs nothing else. Anything else needs
    atc's output: a run whose files were never seen (they can come and go with the session between
    two looks) shows only there. Every run that atc printed as started, or whose program wrote
    output ("[N:out]", "[N:err]"), must have a `go` with `proceed: true` that was seen and judged go
    first or unrelated to the Stop; else it is 判定不能. Then the last run decides: go first if its
    `go` was, Stop first if it has no `go` with `proceed: true`. Without atc's output, 判定不能."""
    basis = {"notices": {}, "runs": {}}

    def judged(result, reason):
        return {"result": result, "reason": reason, "basis": basis}

    if not files:
        return judged(UNDECIDED, "the session was not observed")
    notices, gos, adapters, generations = {}, {}, {}, {}
    for name, entries in files.items():
        for pattern, into in ((NOTICE, notices), (GO, gos), (STARTED, adapters)):
            match = pattern.fullmatch(name)
            if match:
                if len(entries) != 1:
                    return judged(UNDECIDED, "%s was seen to appear %d times" % (name, len(entries)))
                into[int(match[1])] = entries[0]
        match = GENERATION.fullmatch(name)
        if match:
            # Only the request and atc's answer name the adapter.
            content = entries[-1].get("content") if was_read(entries[-1]) else None
            adapter = content.get("adapter") if isinstance(content, dict) else None
            if type(adapter) is int:
                generations[int(match[1])] = adapter
            else:
                generations.setdefault(int(match[1]), None)
    starts = {}
    for adapter, entry in adapters.items():
        content = entry.get("content") if was_read(entry) else None
        start = content.get("start") if isinstance(content, dict) else None
        starts[adapter] = start if type(start) is int else None
    stops = sorted((number, stop_of(entry)) for number, entry in notices.items() if stop_of(entry) is not None)
    for number, entry in sorted(notices.items()):
        content = entry.get("content") if was_read(entry) else None
        basis["notices"][number] = {"event": event_of(entry),
                                    "start": content.get("start") if isinstance(content, dict) else None,
                                    "read": entry.get("read", "ok" if was_read(entry) else None),
                                    "removed": entry.get("removed")}

    def prior_unknown(below, go):
        """Why a notice before number `below` may have been a Stop that atc read before `go`, or None."""
        missing = [number for number in range(1, below) if number not in notices]
        if missing:
            return "notice(s) %s were never seen" % missing
        unread = [number for number in range(1, below) if not was_read(notices[number])
                  and order(go["appeared"], notices[number]["appeared"]) is not True]
        if unread:
            return "notice(s) %s, which may have come before the go, were not read" % unread
        return None

    def judge_go(run, go, start):
        mine = [(number, notices[number]) for number, of in stops if start is None or of == start]
        whose = "adapter %d" % start if start is not None else "an adapter that is not known"
        if start is not None:
            for number, notice in mine:
                if notice.get("removed") == "alone" and order(notice["gone"], go["appeared"]) is True:
                    return VIOLATION, ("go %d (proceed: true, %s) appeared after notice %d (disconnecting) was removed, "
                                       "so after atc had read that Stop" % (run, whose, number))
        if not mine:
            if not stops:
                return UNDECIDED, "no notice of disconnecting was seen"
            last = max(notices)
            if start is not None and order(go["appeared"], notices[last]["appeared"]) is True \
                    and prior_unknown(last + 1, go) is None:
                return "unrelated", "go %d is of %s, which was not stopped before it" % (run, whose)
            return UNDECIDED, "no notice of disconnecting of %s (go %d) was seen" % (whose, run)
        number, first = mine[0]
        if order(go["appeared"], first["appeared"]) is True:
            unknown = prior_unknown(number, go)
            if unknown:
                return UNDECIDED, "go %d appeared before notice %d (disconnecting), but %s" % (run, number, unknown)
            return GO_FIRST, "go %d (proceed: true) appeared before notice %d (disconnecting) appeared" % (run, number)
        if order(first["appeared"], go["appeared"]) is not True:
            return UNDECIDED, "go %d and notice %d (disconnecting) appeared closer than a look" % (run, number)
        if first.get("removed") != "alone":
            return UNDECIDED, ("go %d appeared after notice %d (disconnecting) appeared, and the notice was not seen "
                               "removed by itself before the end, so when atc read it is unknown" % (run, number))
        if order(go["appeared"], first["gone"]) is True:
            return UNDECIDED, ("go %d appeared between the appearance and the removal of notice %d (disconnecting): "
                               "atc may have read it before (it can remove a notice later, P-1)" % (run, number))
        if order(first["gone"], go["appeared"]) is True:
            return UNDECIDED, ("notice %d (disconnecting) was removed before go %d appeared, but the adapter of the "
                               "go is not known" % (number, run))
        return UNDECIDED, "go %d and the removal of notice %d (disconnecting) were closer than a look" % (run, number)

    results = {}
    for run, go in sorted(gos.items()):
        content = go.get("content") if was_read(go) else None
        proceed = content.get("proceed") if isinstance(content, dict) else None
        adapter = generations.get(run)
        start = starts.get(adapter) if adapter is not None else None
        basis["runs"][run] = {"proceed": proceed, "message": content.get("message") if isinstance(content, dict)
                              else None, "adapter": adapter, "start": start}
        if proceed is True:
            results[run] = judge_go(run, go, start)
            basis["runs"][run]["judged"] = list(results[run])
        elif type(proceed) is not bool:
            results[run] = (UNDECIDED, "go %d was not read" % run)
    for kind in (VIOLATION, UNDECIDED):
        for run, (result, reason) in sorted(results.items()):
            if result == kind:
                return judged(kind, reason)
    # Neither go first nor Stop first is final without atc's output: only it tells of a run whose
    # files were never seen (R-1 of DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md).
    if stderr is None or stdout is None:
        return judged(UNDECIDED, "the output of atc is not known, so a run that was not observed cannot be ruled out")
    for run, (result, _) in sorted(results.items()):
        if "run %d started (process" % run not in stderr:
            return judged(UNDECIDED, "go %d has proceed: true, but atc did not print run %d as started" % (run, run))
    # Every run that atc printed as started, or whose program wrote output, was let run by a go that
    # was seen and judged: a run of an earlier adapter or before the Stop counts, one that was not
    # seen does not.
    printed = runs_in_output(stdout, stderr)
    basis["runs in the output"] = printed
    for run, what in sorted(printed.items()):
        if results.get(run, (None,))[0] not in (GO_FIRST, "unrelated"):
            return judged(UNDECIDED, "atc's output shows %s of run %d, but no go with proceed: true was seen for it"
                          % (" and ".join(what), run))
    last = max([*generations, *gos], default=None)
    basis["last run"] = last
    if last in results:
        result, reason = results[last]
        if result == GO_FIRST:
            return judged(GO_FIRST, reason)
        return judged(UNDECIDED, "the last run was let run, and its adapter was not stopped: " + reason)
    # The last run (if any) was not let run, and atc's output shows no run that was not seen.
    if last is None:
        return judged(STOP_FIRST, "no run was asked for")
    if last in gos:
        message = basis["runs"][last]["message"]
        return judged(STOP_FIRST, "go %d has proceed: false (%s)" % (last, message))
    return judged(STOP_FIRST, "run %d got no go, and atc did not print it as started" % last)


def observation(observer, place, cli, began, pattern="", since=None):
    """What a check of DBG3_DESIGN.md 7.2 and 7.3 records: the output, the exit code, the time, the
    files of the session with their intervals in milliseconds from `began` (`time.monotonic`), how
    the Stop was ordered and why, what the observer saw and missed, and what of the run still runs.

    The session is the one that appeared after `since` (`SessionObserver.mark`), or else the one
    that appeared last: a session that was never seen is none, never an earlier one."""
    if since is not None:
        sessions = observer.since(since)
        session = sessions[0] if len(sessions) == 1 else None
    else:
        session = observer.latest()
        sessions = [session] if session else []

    def since_began(interval):
        return None if interval is None else [None if at is None else round((at - began) * 1000, 1) for at in interval]

    files = observer.of(session)
    judged = judge_stop(files, cli.stdout(), cli.stderr())
    if len(sessions) > 1:
        judged = {**judged, "result": UNDECIDED, "reason": "several sessions appeared: %s" % sessions}
    stats = observer.stats()
    return {"code": cli.process.returncode, "seconds": round(time.monotonic() - began, 1), "stdout": cli.stdout(),
            "stderr": cli.stderr(), "session": session, "sessions": sessions, "looks": stats["looks"],
            "longest look (ms)": stats["longest look (ms)"], "observer": stats,
            "files": {name: [{**entry, "appeared": since_began(entry["appeared"]), "gone": since_began(entry["gone"])}
                             for entry in entries]
                      for name, entries in sorted(files.items())},
            "stop": (judged["result"], judged["reason"]), "stop basis": judged["basis"],
            "running": sorted(place.watcher.alive(pattern).values()),
            "zombies": sorted(place.watcher.zombies().values()),
            "programs": programs_of(place)}


def programs_of(place):
    """Every process, of the run or not, whose program is one that a session of `place` built. Only
    seen, never taken for a proof that nothing runs (DBG3_DESIGN.md 7.2)."""
    sessions = os.path.join(place.state, "sessions") + os.sep
    return sorted("%d %s%s" % (key[0], command, " (ended)" if ended else "")
                  for key, (_, command, ended) in processes().items()
                  if command.startswith(sessions) and os.sep + "program" + os.sep in command)


def developer_mode():
    """Whether macOS lets the debugger attach without asking for a password (`DevToolsSecurity`)."""
    output = subprocess.run(["/usr/sbin/DevToolsSecurity", "-status"], capture_output=True, text=True).stdout
    return "enabled" in output


def ask(question):
    """Waits for the person who runs a check by hand. Returns their answer and when it came."""
    answer = input("\n>>> %s\n>>> Enter (or type \"no\" and Enter): " % question).strip().lower()
    return answer, time.monotonic()


def publish(path, value):
    temporary = "%s.%s.tmp" % (path, os.urandom(8).hex())
    with open(os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w", encoding="utf-8") as file:
        json.dump(value, file)
    try:
        os.link(temporary, path)
    finally:
        os.unlink(temporary)


def register(place, instance="check-1", protocol=PROTOCOL, folders=None, pid=None):
    if WINDOWS:
        # atc makes the state directory with its access list and names it (`atc debugger state`).
        result = subprocess.run([place.atc, "debugger", "state"], capture_output=True, text=True, timeout=20,
                                env=place.environment(), cwd=os.path.join(os.environ["SystemRoot"], "System32"))
        answer = json.loads(result.stdout)
        expect(answer.get("status") == "ready" and os.path.normcase(answer["directory"]) == os.path.normcase(place.state),
               "state", answer)
    else:
        for name in ("editors", "requests", "sessions"):
            os.makedirs(os.path.join(place.state, name), exist_ok=True)
        for name in ("", "debugger", "debugger/editors", "debugger/requests", "debugger/sessions"):
            os.chmod(os.path.join(place.root, "state", "atc", name), 0o700)
    path = os.path.join(place.state, "editors", instance + ".json")
    with contextlib.suppress(FileNotFoundError):
        os.unlink(path)
    publish(path, {"protocol": protocol, "instance": instance, "version": "0.0.1", "pid": pid or os.getpid(),
                   "workspaceFolders": [place.workspace] if folders is None else folders})
