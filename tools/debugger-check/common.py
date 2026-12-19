"""Shared parts of the debugger checks: an isolated Contest, the `atc` command under test,
processes, and a stand-in for the editor that speaks the debug protocol.

Everything lives in one new temporary directory. The state and configuration of the user's
atc and VS Code are not used. A process is only signalled when it was started by this run
and its start time still matches; on Windows it also has to be in the job of the run
(`winproc.py`).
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

WINDOWS = os.name == "nt"
if WINDOWS:
    import winproc

HERE = os.path.dirname(os.path.abspath(__file__))
REPOSITORY = os.path.normpath(os.path.join(HERE, "..", ".."))
EXTENSION = os.path.join(REPOSITORY, "extensions", "vscode")
LIMIT = 40
# The version of the files that atc and the extension exchange (`src/debugger/bridge.rs`).
PROTOCOL = 2


class CheckError(Exception):
    pass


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
    if WINDOWS:
        return winproc.table()
    output = subprocess.run(["/bin/ps", "-axww", "-o", "pid=,ppid=,stat=,lstart=,command="],
                            capture_output=True, text=True, errors="replace", env={"LC_ALL": "C"}).stdout
    table = {}
    for line in output.splitlines():
        fields = line.split(None, 8)
        if len(fields) == 9:
            table[int(fields[0]), " ".join(fields[3:8])] = (int(fields[1]), fields[8], fields[2].startswith("Z"))
    return table


class Watcher:
    """Remembers every descendant of the processes this run started. A process that has ended
    but is still in the process table (a zombie) is not running, and is counted apart."""

    def __init__(self):
        self.roots = set()
        # On Windows a number names a process only together with its start time.
        self.root_keys = set()
        self.seen = {}
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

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

    def pid(self, pattern):
        """The only running process of this run whose command matches."""
        return self.key(pattern)[0]

    def key(self, pattern, limit=LIMIT):
        """(number, start time) of the only running process of this run whose command matches."""
        found = until("a process that matches %r" % pattern, lambda: self.alive(pattern), limit)
        expect(len(found) == 1, "expected one process", pattern, found)
        return next(iter(found))

    def kill_all(self):
        self.kill_all_but()

    def kill_all_but(self, *spared):
        for pid, start in self.alive():
            if pid not in spared:
                if WINDOWS:
                    winproc.terminate((pid, start))
                    continue
                with contextlib.suppress(ProcessLookupError):
                    os.kill(pid, signal.SIGKILL)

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


class Place:
    """A Workspace with one Contest, and the state and configuration directories of one run."""

    def __init__(self, atc, flags=None, compiler=None):
        self.atc = os.path.realpath(atc)
        # Set by a check whose session could not be confirmed to have ended: its files stay until
        # the system restarts (INVARIANTS.md 12).
        self.keep = False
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

    def close(self):
        for close in reversed(self.closers):
            with contextlib.suppress(Exception):
                close()
        self.watcher.kill_all()
        self.watcher.close()
        if self.keep:
            print("kept until the system restarts: " + self.root, flush=True)
        else:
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
        self.process = subprocess.Popen([place.atc, *arguments], cwd=place.contest, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                        env=place.environment(**(environment or {})), creationflags=flags)
        place.watcher.add(self.process.pid)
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
        self.adapter = subprocess.Popen(
            [atc or self.place.atc, "debugger", "adapter-host", "--session", self.session, "--instance", self.instance,
             "--start", str(self.starts)],
            cwd=self.described()["hostDirectory"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            env=self.place.environment(**environment))
        self.place.watcher.add(self.adapter.pid)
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

class SessionObserver:
    """Watches the files of every session in a state directory from outside, in a thread of its
    own: when each file of a session directory, `gen/`, and `status/` was first and last seen, and
    what it held. atc is not changed for it.

    A time is an interval: from the start of the last look that did not see the change to the end
    of the first one that did. Two changes whose intervals overlap cannot be put in order, and
    what was there for less than a look can be missed altogether: `order` and `classify_stop` say
    so (判定不能) rather than guess. The owner looks every 20 ms; that alone orders nothing."""

    def __init__(self, state, interval=0.002):
        self.sessions = os.path.join(state, "sessions")
        self.interval = interval
        self.entries = {}
        self.looks = 0
        self.longest = 0.0
        self.lock = threading.Lock()
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _list(self):
        found = set()
        with contextlib.suppress(OSError):
            for session in os.listdir(self.sessions):
                found.add(session + "/")
                for part in ("", "gen", "status"):
                    with contextlib.suppress(OSError):
                        for name in os.listdir(os.path.join(self.sessions, session, part)):
                            if not name.startswith(".") and not name.endswith(".tmp"):
                                found.add("/".join(filter(None, (session, part, name))))
        return found

    def _read(self, name):
        if not name.endswith(".json"):
            return None
        with contextlib.suppress(OSError, ValueError):
            with open(os.path.join(self.sessions, name), encoding="utf-8") as file:
                return json.load(file)
        return None

    def _run(self):
        seen, previous = set(), time.monotonic()
        while not self.stopped.is_set():
            began = time.monotonic()
            found = self._list()
            ended = time.monotonic()
            with self.lock:
                self.looks += 1
                self.longest = max(self.longest, ended - previous)
                for name in found - seen:
                    self.entries.setdefault(name, []).append(
                        {"appeared": (previous, ended), "gone": None, "content": self._read(name)})
                for name in seen - found:
                    self.entries[name][-1]["gone"] = (previous, ended)
                for name in found & seen:
                    entry = self.entries[name][-1]
                    if entry["content"] is None and name.endswith(".json"):
                        entry["content"] = self._read(name)
            seen, previous = found, began
            time.sleep(self.interval)

    def of(self, session):
        """{name within the session: [entries]} of one session."""
        with self.lock:
            return {name[len(session) + 1:]: [dict(entry) for entry in entries]
                    for name, entries in self.entries.items() if name.startswith(session + "/")}

    def latest(self):
        with self.lock:
            names = [(entries[0]["appeared"][1], name[:-1]) for name, entries in self.entries.items()
                     if name.endswith("/")]
        return max(names)[1] if names else None

    def close(self):
        self.stopped.set()
        self.thread.join()


def order(first, second):
    """Whether the change at interval `first` came before the one at `second`: True, False, or None
    when the intervals overlap."""
    if first[1] < second[0]:
        return True
    if second[1] < first[0]:
        return False
    return None


def classify_stop(files):
    """How a session ended that the editor stopped while the program was started, from what
    `SessionObserver.of` saw: ("stop first" | "go first" | "violation" | "判定不能", why).

    The owner reads a notice and removes it in one step, before it decides on the launch hook's
    record (DBG2_DESIGN.md 17.3), so the removal of `disconnecting` is when the owner knew of the
    Stop at the latest. A `go` with `proceed: true` that appeared after that is a violation; one
    that appeared before is the normal Stop of a running program."""
    gos = [(name, entry) for name, entries in files.items() if re.fullmatch(r"gen/\d+\.go\.json", name)
           for entry in entries]
    if any(entry["content"] is None for _, entry in gos):
        return "判定不能", "a go file was not read"
    proceeding = [entry for _, entry in gos if entry["content"].get("proceed") is True]
    if not proceeding:
        return "stop first", "no go" if not gos else "go with proceed: false"
    go = proceeding[0]
    notices = [entry for name, entries in files.items() if name.startswith("status/") for entry in entries]
    stops = [entry for entry in notices if (entry["content"] or {}).get("event") == "disconnecting"]
    unread = [entry for entry in notices if entry["content"] is None]
    if not stops and not unread:
        return "判定不能", "no notice of disconnecting was seen"
    for entry in stops + unread:
        if entry["gone"] and order(entry["gone"], go["appeared"]) is True:
            if entry in stops:
                return "violation", "go with proceed: true appeared after the owner removed disconnecting"
            return "判定不能", "a notice that was not read was removed before the go"
    if stops and all(entry["gone"] is None or order(go["appeared"], entry["gone"]) is True for entry in stops) \
            and not unread:
        return "go first", "go with proceed: true before the owner read disconnecting"
    return "判定不能", "the go and the removal of disconnecting were closer than a look"


def observation(observer, place, cli, began, pattern=""):
    """What a check of DBG3_DESIGN.md 7.2 and 7.3 records: the output, the exit code, the time, the
    files of the last session with their intervals in milliseconds from `began`, and what of the
    run still runs."""
    session = observer.latest()

    def since(interval):
        return None if interval is None else [round((at - began) * 1000, 1) for at in interval]

    files = observer.of(session) if session else {}
    return {"code": cli.process.returncode, "seconds": round(time.monotonic() - began, 1), "stdout": cli.stdout(),
            "stderr": cli.stderr(), "session": session, "looks": observer.looks,
            "longest look (ms)": round(observer.longest * 1000, 1),
            "files": {name: [{"appeared": since(entry["appeared"]), "gone": since(entry["gone"]),
                              "content": entry["content"]} for entry in entries]
                      for name, entries in sorted(files.items())},
            "stop": classify_stop(files) if files else None,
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
