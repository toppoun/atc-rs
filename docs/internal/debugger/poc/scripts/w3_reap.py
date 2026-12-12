"""DBG0-W3 (Windows): ends of a session and what is left, with and without the adapter host.

Usage: python -I -B w3_reap.py <poc_dir> <22|23> <scenario>[=<adapter>] [...]
  <adapter>: lldb (default), or gdb (the same host and owner around gdb -i=dap)
The debuggee w3_spawn starts a child and a grandchild, then the script stops at BP:spawned.
Scenarios
  direct_<how>   adapter started directly: disconnect kill_adapter close_stdin exit_parent
  host_<how>     adapter inside w3_adapter_host.py: disconnect kill_adapter kill_host close_stdin
                 exit_parent owner_killed (the owner is a process that gets killed) owner_release
                 (the owner lets go of its lock) owner_killed_running (the debuggee runs) breakaway
  host_hang      the adapter hangs in an unbounded expansion; the owner forces the end
  host_cancel    the owner is killed at several points while the adapter starts
  host_stale     the host is started after the owner ended
  owner_stalled  the owner process is suspended: nothing may be ended
Liveness is checked with handles opened while the process ran, never with a PID.
"""
import ctypes
import ctypes.wintypes as wt
import os
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
import w3_env as env  # noqa: E402
from w3_dap import Session, run  # noqa: E402
from w3_owner import INVALID, _k32, open_file  # noqa: E402

HOST = os.path.join(env.HERE, "w3_adapter_host.py")
OWNER = os.path.join(env.HERE, "w3_owner.py")
k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.OpenJobObjectW.restype = wt.HANDLE
k32.OpenJobObjectW.argtypes = [wt.DWORD, wt.BOOL, wt.LPCWSTR]
k32.QueryInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p]
k32.CloseHandle.argtypes = [wt.HANDLE]


class GdbSession(Session):
    def __init__(self, poc, version, name, host=(), **_):
        self.poc = poc
        self.c = DapClient([*host, env.GDB, "-q", "-x", os.path.join(env.HERE, "w3_safe_printers.py"), "-i=dap"], cwd=poc,
                           log_path=os.path.join(poc, "dap-w3-gdb-%s.log" % name))
        self.c.request("initialize", {"clientID": "atc-w3", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})


def job_pids(name):
    """The processes in the host's named job. The handle is closed again at once: an extra open handle
    would keep a kill-on-close job alive."""
    job = k32.OpenJobObjectW(4, False, name)
    if not job:
        return None
    buf = (ctypes.c_size_t * 65)()
    k32.QueryInformationJobObject(job, 3, ctypes.byref(buf), ctypes.sizeof(buf), None)
    k32.CloseHandle(job)
    count = buf[0] >> 32  # {DWORD assigned, DWORD in list, ULONG_PTR pids[]}
    return list(buf[1:1 + count])


def lock_free(path):
    h = open_file(path, 0, 0x40000000, 3)
    if h == INVALID:
        return False
    _k32.CloseHandle(h)
    return True


def wait_gone(tracked, seconds=6):
    t = time.monotonic()
    while any(x.alive() for x in tracked) and time.monotonic() - t < seconds:
        time.sleep(0.005)
    return {"left": sorted(x.name for x in tracked if x.alive()), "ms": round((time.monotonic() - t) * 1000)}


class Case:
    def __init__(self, poc, version, adapter, host, owner_process=False, mode="keep", program="w3_spawn", bp="spawned", args=None):
        self.poc, self.sdir = poc, os.path.join(poc, "sess-reap-" + uuid.uuid4().hex[:6])
        self.job = r"Local\atc-dbg-w3-" + uuid.uuid4().hex
        self.owner = subprocess.Popen([sys.executable, "-I", "-B", "-u", OWNER, "serve", self.sdir, os.path.join(poc, "empty.in"), poc],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.owner.stdout.readline()
        self.alive = os.path.join(self.sdir, "owner.alive")
        self.lock = os.path.join(self.sdir, "adapter-1.lock")
        self.prefix = [sys.executable, "-I", "-B", "-u", HOST, "--lock", self.lock, "--owner", self.alive, "--job", self.job, "--"] if host else []
        cls = GdbSession if adapter == "gdb" else Session
        self.s = cls(poc, version, "reap", host=self.prefix)
        src = os.path.join(poc, program + ".cpp")
        args = args if args is not None else ["parent", mode]
        self.s.launch({"program": os.path.join(poc, program + ".exe"), "args": args, "cwd": poc}, [env.markers(src)[bp]], src)
        _, st = self.s.stopped()
        self.tid = st["body"]["threadId"]
        time.sleep(0.3)
        self.tree = env.descendants(self.s.c.p.pid)
        self.me = env.Tracked(self.s.c.p.pid, "host" if host else "adapter")
        self.root = self.adapter() if host else self.me

    def adapter(self):
        return next(x for x in self.tree if x.name.lower() in ("lldb-dap.exe", "gdb.exe"))

    def names(self):
        return sorted(x.name for x in self.tree)

    def close(self):
        if self.owner.poll() is None:
            self.owner.kill()
        self.owner.wait()
        if self.s.c.p.poll() is None:
            self.s.c.p.kill()
        self.s.c.close()
        for x in self.tree:  # what this scenario did not reap: the same process (open handle), and a PoC program
            if x.alive() and x.name.lower() in ("w3_spawn.exe", "m_locals.exe", "lldb-dap.exe", "lldb-server.exe", "gdb.exe"):
                subprocess.run(["taskkill", "/F", "/PID", str(x.pid)], capture_output=True)
            x.close()


def scenario(poc, version, how, host, adapter="lldb"):
    case = Case(poc, version, adapter, host, mode="breakaway" if how == "breakaway" else "keep")
    s, r = case.s, {"processes": None}
    try:
        r["processes"] = case.names()
        if host:
            pids = job_pids(case.job)
            r["not_in_job"] = [x.name for x in case.tree if x.pid not in pids]
            r["adapter_lock_free_before"] = lock_free(case.lock)
        if how == "disconnect":
            s.c.send("disconnect", {"terminateDebuggee": True})
        elif how == "kill_adapter":
            subprocess.run(["taskkill", "/F", "/PID", str(case.root.pid)], capture_output=True)
        elif how in ("kill_host",):
            s.c.p.kill()
        elif how == "close_stdin":
            s.c.p.stdin.close()
        elif how == "breakaway":
            r["debuggee_said"] = "see not_in_job"
            s.c.send("disconnect", {"terminateDebuggee": True})
        elif how == "exit_parent":
            f = s.frames(case.tid, 1)[0]
            s.evaluate("spawned = 0", f["id"], "repl" if adapter == "lldb" else "watch")
            s.c.send("continue", {"threadId": case.tid})
            try:
                r["exitCode"] = s.c.wait_event("exited", 5)[1]["body"]["exitCode"]
            except TimeoutError:
                r["exitCode"] = "timeout"
            r["after_exit_before_session_end"] = sorted(x.name for x in case.tree if x.alive())
            s.c.send("disconnect", {"terminateDebuggee": True})
        elif how in ("owner_killed", "owner_killed_running"):
            if how.endswith("running"):
                s.c.request("continue", {"threadId": case.tid})
                time.sleep(0.3)
            case.owner.kill()
        elif how == "owner_release":
            case.owner.stdin.close()  # this stand-in exits; the lock is what the host watches
        r["gone"] = wait_gone([*case.tree, case.me] if host else case.tree)
        if host:
            try:
                r["host_exit"] = s.c.p.wait(5)
            except subprocess.TimeoutExpired:
                r["host_exit"] = "running"
            r["adapter_lock_free_after"] = lock_free(case.lock)
        r["adapter_connection_closed"] = s.c.closed
    finally:
        case.close()
    return r


def hang(poc, version, adapter="lldb"):
    """The adapter is busy in a request that never ends. Nothing here uses DAP to get out."""
    case = Case(poc, version, adapter, True, program="m_locals", bp="entry", args=["41"])
    s, r = case.s, {}
    try:
        f = s.frames(case.tid, 1)[0]
        v = next(x for x in s.vars(s.locals_ref(f["id"]))["body"]["variables"] if x["name"] == "um")
        seq = s.c.send("variables", {"variablesReference": v["variablesReference"]})
        time.sleep(3)
        r["expansion_answered"] = seq in s.c.responses
        d = s.c.send("disconnect", {"terminateDebuggee": True})
        time.sleep(2)
        r["disconnect_answered_in_2s"] = d in s.c.responses
        t = time.monotonic()
        case.owner.stdin.close()
        r["gone"] = wait_gone([*case.tree, case.me])
        r["host_exit"], r["total_ms"] = s.c.p.wait(5), round((time.monotonic() - t) * 1000)
    finally:
        case.close()
    return r


def cancel(poc, version, adapter="lldb"):
    """Kill the owner 0 to 800 ms after the host was started, without waiting for any DAP answer."""
    out = []
    exe = env.GDB if adapter == "gdb" else env.lldb_dap(version)
    for delay in (0, 50, 75, 100, 125, 150, 200, 400, 800):
        sdir = os.path.join(poc, "sess-cancel-" + uuid.uuid4().hex[:6])
        owner = subprocess.Popen([sys.executable, "-I", "-B", "-u", OWNER, "serve", sdir, os.path.join(poc, "empty.in"), poc], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        owner.stdout.readline()
        host = subprocess.Popen([sys.executable, "-I", "-B", "-u", HOST, "--lock", os.path.join(sdir, "adapter-1.lock"), "--owner", os.path.join(sdir, "owner.alive"), "--",
                                 exe, *(["-q", "-i=dap"] if adapter == "gdb" else [])], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env.child_env())
        time.sleep(delay / 1000)
        tree = env.descendants(host.pid)
        owner.kill()
        owner.wait()
        t = time.monotonic()
        try:
            code = host.wait(8)
        except subprocess.TimeoutExpired:
            code = "running"
        out.append({"delay_ms": delay, "started": [x.name for x in tree], "host_exit": code, "ms": round((time.monotonic() - t) * 1000), "left": wait_gone(tree, 2)["left"]})
        if code == "running":
            host.kill()
    return out


def stale(poc, version, adapter="lldb"):
    sdir = os.path.join(poc, "sess-stale-" + uuid.uuid4().hex[:6])
    os.makedirs(sdir)
    open(os.path.join(sdir, "owner.alive"), "w").close()
    host = subprocess.run([sys.executable, "-I", "-B", "-u", HOST, "--lock", os.path.join(sdir, "adapter-1.lock"), "--owner", os.path.join(sdir, "owner.alive"), "--", env.lldb_dap(version)],
                          stdin=subprocess.DEVNULL, capture_output=True, env=env.child_env(), timeout=20)
    return {"host_exit": host.returncode, "adapter_started": False if host.returncode == 4 else "unknown"}


def stalled(poc, version, adapter="lldb"):
    case = Case(poc, version, adapter, True)
    ntdll = ctypes.WinDLL("ntdll")
    ntdll.NtSuspendProcess.argtypes = [wt.HANDLE]
    try:
        ntdll.NtSuspendProcess(int(case.owner._handle))
        time.sleep(3)
        return {"alive_after_3s": sorted(x.name for x in case.tree if x.alive()), "threads_answered": case.s.c.request("threads")["success"]}
    finally:
        case.close()


SCENARIOS = {"host_hang": hang, "host_cancel": cancel, "host_stale": stale, "owner_stalled": stalled}
for _how in ("disconnect", "kill_adapter", "close_stdin", "exit_parent"):
    SCENARIOS["direct_" + _how] = (lambda h: lambda p, v, a="lldb": scenario(p, v, h, False, a))(_how)
for _how in ("disconnect", "kill_adapter", "kill_host", "close_stdin", "exit_parent", "owner_killed", "owner_release", "owner_killed_running", "breakaway"):
    SCENARIOS["host_" + _how] = (lambda h: lambda p, v, a="lldb": scenario(p, v, h, True, a))(_how)

if __name__ == "__main__":
    run(SCENARIOS, sys.argv[1:])
