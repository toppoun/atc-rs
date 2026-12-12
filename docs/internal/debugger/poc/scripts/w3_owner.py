"""DBG0-W3 (Windows): the owner side (atc-rs stand-in) of sessions, generations and output pipes.

As a module: Owner. It creates the session directory, holds two locks, snapshots the input, and arms a
generation when gen/<n>.request appears: it closes the previous generation's pipes, creates a new
pair whose names contain n and a random part (never reused), then publishes gen/<n>.ready.
Generation numbers come from the request only, never from pipe connections or DAP events.

Two requesters are supported, for the same owner:
  hook    m_lldb_gen.py inside LLDB (needs an LLDB with Python)
  script  `w3_owner.py arm <session>`, run by LLDB's own `platform shell` (no Python in LLDB). It claims
          the next generation, waits for ready, and writes <session>/launch.lldb, which LLDB then runs
          with `command source`. A failed handshake leaves no launch.lldb. Known gap: `arm` removes the
          previous generation's files, so they survive when `arm` itself cannot be started. The names
          are fixed because launchCommands do not change between Restarts; a product has to remove the
          files on the owner's side as well and to check the generation inside them.
LLDB on Windows ignores a redirection target that it cannot open. launch.lldb therefore stops the
process at its entry point, and `check` (another `platform shell`) writes <session>/checked.lldb only
if the owner saw both pipes connect; a second `command source` reads it.
The files matter: LLDB reports a `platform shell` whose command failed, and a failing command inside a
sourced file, as a success. Only a file that `command source` cannot open makes the launch fail.

Commands:
  python -I -B -u w3_owner.py arm <session_dir>
  python -I -B -u w3_owner.py check <session_dir>
  python -I -B -u w3_owner.py serve <session_dir> <stdin_file> <cwd> [args...]   (an owner to kill)
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import shutil
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

LIMIT = 8 * 1024 * 1024
ARM_SECONDS = float(os.environ.get("ATC_W3_ARM_SECONDS", "5"))
_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.CreateFileW.restype = wt.HANDLE
_k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]
_k32.LockFileEx.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, ctypes.c_void_p]
_k32.CloseHandle.argtypes = [wt.HANDLE]
INVALID = wt.HANDLE(-1).value


def open_file(path, share, access=0xC0000000, disposition=4):
    return _k32.CreateFileW(path, access, share, None, disposition, 0x80, None)


def lock_range(handle, wait):
    """LockFileEx on one byte. The kernel releases it when the holder's process ends for any reason."""
    ov = (ctypes.c_byte * 32)()
    return bool(_k32.LockFileEx(handle, 2 | (0 if wait else 1), 0, 1, 0, ctypes.byref(ov)))  # exclusive


def atomic_write(path, text):
    tmp = "%s.%d.tmp" % (path, os.getpid())
    with open(tmp, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    os.replace(tmp, path)


def lldb_quote(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"').replace("`", "\\`") + '"'


def launch_commands(spec):
    """The LLDB commands for one generation. `-s` stops at entry; lldb-dap then continues the process."""
    cmd = ["process", "launch", "-s", "-w", lldb_quote(spec["cwd"])]
    for flag, key in (("-i", "stdin"), ("-o", "stdout"), ("-e", "stderr")):
        cmd += [flag, lldb_quote(spec[key])]
    for key, value in spec.get("env", {}).items():  # for example the PATH of atc-rs's normal runs
        cmd += ["-E", lldb_quote("%s=%s" % (key, value))]
    launch = " ".join(cmd + ["--"] + [lldb_quote(a) for a in spec.get("args", [])])
    return launch + "\n"


class Owner:
    def __init__(self, session_dir, stdin_path, cwd, args=(), policy="allow", fault=None, env=None):
        """policy: allow, or refuse (generation 2 and later). fault: see _arm (tests only)."""
        from w2_pipe_server import PipeReader
        self.reader = PipeReader
        self.dir = session_dir
        self.gen_dir = os.path.join(session_dir, "gen")
        os.makedirs(self.gen_dir)
        self.input = os.path.join(session_dir, "input.bin")
        shutil.copyfile(stdin_path, self.input)
        self.cwd, self.args, self.policy, self.fault, self.env = cwd, list(args), policy, fault, dict(env or {})
        self.locks = [open_file(os.path.join(session_dir, "owner.lock"), 0),  # for a probe by opening (Node)
                      open_file(os.path.join(session_dir, "owner.alive"), 7)]  # for a blocking wait (adapter host)
        if INVALID in self.locks or not lock_range(self.locks[1], False):
            raise OSError("session is already owned")
        self.generations, self.current = {}, 0
        self.t0, self.log = time.monotonic(), []
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self._watch, daemon=True)
        self.thread.start()

    def note(self, what):
        self.log.append((round(time.monotonic() - self.t0, 3), what))

    def _finish(self, n):
        g = self.generations.get(n)
        if g and not g["closed"]:
            g["closed"] = True
            # The previous debuggee is gone by now in a normal Restart, so this only drains what is left.
            for r in g["readers"]:
                r.done.wait(0.5 if r.client_pid else 0)
                r.close()
            self.note("closed gen %d" % n)

    def _arm(self, n):
        if self.current:
            self._finish(self.current)
        self.current = n
        if self.fault == "silent" and n > 1:
            return self.note("gen %d requested, no answer" % n)
        if self.policy == "refuse" and n > 1:
            spec = {"refuse": "Restart is not supported. Stop and start the debugger from atc again."}
        else:
            base = r"\\.\pipe\atc-dbg-%s-%d" % (uuid.uuid4().hex[:24], n)
            names = {"stdout": base + "-out", "stderr": base + "-err"}
            readers = [self.reader(names["stdout"], LIMIT)]
            if not (self.fault == "no-stderr" or self.fault == "no-stderr-2" and n > 1):
                readers.append(self.reader(names["stderr"], LIMIT))
            self.generations[n] = {"readers": readers, "closed": False}
            spec = {"stdin": self.input, **names, "cwd": self.cwd, "args": self.args, "env": self.env}
            if self.fault == "no-stdin":
                spec["stdin"] += ".missing"
        atomic_write(os.path.join(self.gen_dir, "%d.ready" % n), json.dumps(spec))
        self.note("armed gen %d%s" % (n, " (refused)" if "refuse" in spec else ""))

    def _watch(self):
        while not self.stop.is_set():
            g = self.generations.get(self.current)
            if g and not g.get("connected") and len(g["readers"]) == 2 and all(r.client_pid for r in g["readers"]):
                g["connected"] = True
                atomic_write(os.path.join(self.gen_dir, "%d.connected" % self.current), "")
                self.note("both pipes of gen %d connected" % self.current)
            if os.path.exists(os.path.join(self.gen_dir, "%d.request" % (self.current + 1))):
                self._arm(self.current + 1)
            time.sleep(0.01)

    def text(self, n, stream=0):
        return bytes(self.generations[n]["readers"][stream].retained).decode(errors="replace").replace("\r\n", "\n")

    def report(self):
        return {n: [{"total": r.total, "kept": len(r.retained), "dropped": r.dropped, "client": r.client_pid,
                     "events": [e[:2] for e in r.events], "head": bytes(r.retained[:150]).decode(errors="replace")} for r in g["readers"]]
                for n, g in self.generations.items()}

    def close(self):
        self.stop.set()
        self.thread.join(2)
        for n in list(self.generations):
            self._finish(n)
        for h in self.locks:
            _k32.CloseHandle(h)
        return self.report()


def arm(session):
    """Requester without Python in LLDB: claim the next generation and hand its commands to LLDB."""
    script = os.path.join(session, "launch.lldb")
    for name in (script, os.path.join(session, "checked.lldb")):
        if os.path.exists(name):
            os.remove(name)  # whatever happens below, the old generation's files are gone
    n = 1
    while True:
        try:
            os.close(os.open(os.path.join(session, "gen", "%d.request" % n), os.O_WRONLY | os.O_CREAT | os.O_EXCL))
            break
        except FileExistsError:
            n += 1
    ready = os.path.join(session, "gen", "%d.ready" % n)
    deadline = time.monotonic() + ARM_SECONDS
    while not os.path.exists(ready):
        if time.monotonic() > deadline:
            print("atc: generation %d was not armed by its owner" % n)
            return 3
        time.sleep(0.02)
    with open(ready, encoding="utf-8") as f:
        spec = json.load(f)
    if spec.get("refuse"):
        print("atc: " + spec["refuse"])
        return 4
    if not os.path.isfile(spec["stdin"]):  # LLDB would start the program with a console as stdin
        print("atc: the input of generation %d is missing" % n)
        return 5
    atomic_write(script, launch_commands(spec))
    print("atc generation %d" % n)
    return 0


def check(session):
    """Runs while the new process is stopped at its entry point."""
    gen = os.path.join(session, "gen")
    n = max(int(x.split(".")[0]) for x in os.listdir(gen) if x.endswith(".request"))
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        if os.path.exists(os.path.join(gen, "%d.connected" % n)):
            atomic_write(os.path.join(session, "checked.lldb"), "# generation %d\n" % n)
            return 0
        time.sleep(0.01)
    print("atc: stdout or stderr of generation %d was not connected" % n)
    return 6


def serve(session, stdin_path, cwd, *args):
    Owner(session, stdin_path, cwd, args)
    print("ready", flush=True)
    sys.stdin.read()
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit({"arm": arm, "check": check, "serve": serve}[sys.argv[1]](*sys.argv[2:]))
