"""DBG0-M (macOS): process tree, termination and reaping with lldb-dap.

Usage: python3 -I -B m_reap.py <poc_dir> <scenario> [...]
The debuggee m_spawn starts a child, which starts a leaf ("grandchild"). The script stops at the
BP:spawned marker of m_spawn.cpp (child and leaf running), records pid/ppid/pgid/sid of lldb-dap, debugserver and the three
programs, ends the session in the scenario's way, waits, and reports which processes remain.
It only signals processes it started (lldb-dap, the optional adapter host) or that carry its own
unique session tag in their command line; it never uses a saved PID alone.
Scenarios: disconnect disconnect_setsid kill_adapter kill_debugserver close_stdin exit_parent
           host_kill_host host_owner_gone host_owner_gone_setsid
           guard_<how> (launch hook + group guard; how: disconnect kill_adapter close_stdin
           kill_debugserver owner_gone exit_parent restart), guard_owner_gone_setsid,
           guard_host_owner_gone, guard_host_kill_host
"""
import json
import os
import signal
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
from m_dap import Session  # noqa: E402
from m_env import LLDB_DAP, proc_rows  # noqa: E402
from m_locals import markers  # noqa: E402

HOST = os.path.join(os.path.dirname(os.path.abspath(__file__)), "m_adapter_host.py")


def tree(tag, adapter_pid, extra_pids=()):
    rows = [r for r in proc_rows(tag)]
    rows += [r for r in proc_rows("debugserver") if r["ppid"] in {adapter_pid, *extra_pids} or r["pid"] in extra_pids]
    rows += [r for r in proc_rows("lldb-dap") if r["pid"] in {adapter_pid, *extra_pids}]
    seen, out = set(), []
    for r in rows:
        if r["pid"] not in seen:
            seen.add(r["pid"])
            out.append(r)
    return out


def alive(pids):
    """Pids that still run (zombies, which only wait for their parent to reap them, are excluded)."""
    if not pids:
        return []
    res = subprocess.run(["ps", "-o", "pid=,stat=", "-p", ",".join(str(p) for p in pids)], capture_output=True, text=True).stdout
    return [int(line.split()[0]) for line in res.splitlines() if line.split() and "Z" not in line.split()[1]]


def run(poc, how, mode="keep", host=False):
    tag = "reap-" + uuid.uuid4().hex[:8]  # passed to the child and the leaf in argv
    prog = os.path.join(poc, "m_spawn")
    bp = markers(os.path.join(poc, "m_spawn.cpp"))["spawned"]
    owner_lock = None
    if host:
        lock_path = os.path.join(poc, tag + ".owner.lock")
        owner_lock = subprocess.Popen([sys.executable, "-I", "-B", "-c",
                                       "import fcntl,os,sys,time\nfd=os.open(sys.argv[1],os.O_RDWR|os.O_CREAT,0o600)\nfcntl.flock(fd,fcntl.LOCK_EX)\nprint('locked',flush=True)\ntime.sleep(3600)", lock_path],
                                      stdout=subprocess.PIPE, text=True)
        owner_lock.stdout.readline()
        cmd = [sys.executable, "-I", "-B", HOST, "--owner-lock", lock_path, "--", LLDB_DAP]
    else:
        cmd = [LLDB_DAP]
    s = Session.__new__(Session)
    s.poc = poc
    s.c = DapClient(cmd, cwd=poc, log_path=os.path.join(poc, "dap-m-reap-%s.log" % how))
    s.init = s.c.request("initialize", {"clientID": "atc-dbgm", "adapterID": "lldb-dap", "pathFormat": "path", "linesStartAt1": True, "columnsStartAt1": True})
    r = {"how": how, "mode": mode, "host": host}
    try:
        s.launch({"program": prog, "args": ["parent", mode, tag], "cwd": poc}, [bp], os.path.join(poc, "m_spawn.cpp"))
        _, pe = s.c.wait_event("process", 10)
        _, st = s.stopped()
        time.sleep(0.5)
        before = tree(tag, s.c.p.pid)
        r["before"] = before
        pids = [x["pid"] for x in before]
        t = time.monotonic()
        if how == "disconnect":
            s.c.request("disconnect", {"terminateDebuggee": True})
        elif how == "kill_adapter":
            s.c.p.kill()
            s.c.p.wait()
        elif how == "kill_debugserver":
            ds = [x for x in before if "debugserver" in x["cmd"]]
            os.kill(ds[0]["pid"], signal.SIGKILL)
        elif how == "close_stdin":
            s.c.p.stdin.close()
            try:
                s.c.p.wait(5)
            except subprocess.TimeoutExpired:
                r["adapter_after_stdin_close"] = "still running after 5 s"
        elif how == "exit_parent":
            s.c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "m_spawn.cpp")}, "breakpoints": []})
            s.c.request("evaluate", {"expression": "spawned = 0", "frameId": s.frames(st["body"]["threadId"], 1)[0]["id"], "context": "repl"})
            s.c.request("continue", {"threadId": st["body"]["threadId"]})
            try:
                _, ex = s.c.wait_event("exited", 10)
                r["parent_exitCode"] = ex["body"]["exitCode"]
            except TimeoutError:
                r["parent_exitCode"] = "timeout"
        elif how == "kill_host":
            s.c.p.kill()  # the host is the adapter process here
            s.c.p.wait()
        elif how == "owner_gone":
            owner_lock.kill()
        time.sleep(3)
        r["after_seconds"] = round(time.monotonic() - t, 1)
        left = alive(pids)
        now = {x["pid"]: x for x in proc_rows(tag)}
        r["left"] = [dict(x, stat_after=now.get(x["pid"], {}).get("stat"), ppid_after=now.get(x["pid"], {}).get("ppid")) for x in before if x["pid"] in left]
    finally:
        for x in tree(tag, -1):  # clean up only processes that carry this run's tag
            if tag in x["cmd"]:
                try:
                    os.kill(x["pid"], signal.SIGKILL)
                except ProcessLookupError:
                    pass
        if s.c.p.poll() is None:
            s.c.p.kill()
        s.c.p.wait()
        if owner_lock:
            owner_lock.kill()
            os.unlink(os.path.join(poc, tag + ".owner.lock"))
    return r


def run_guard(poc, how, mode="keep", host=False):
    """Same tree, launched through m_lldb_gen.py with the group guard (m_group_guard.py)."""
    from m_dap import gen_cfg
    from m_owner import Owner
    tag = "guard-" + uuid.uuid4().hex[:8]
    sdir = os.path.join(poc, "sess-" + tag)
    owner = Owner(sdir, os.path.join(poc, "empty.in"), cwd=poc, args=["parent", mode, tag], guard=True)
    src = os.path.join(poc, "m_spawn.cpp")
    bp = markers(src)["spawned"]
    if host:
        s = Session.__new__(Session)
        s.poc = poc
        s.c = DapClient([sys.executable, "-I", "-B", HOST, "--owner-lock", os.path.join(sdir, "owner.lock"), "--", LLDB_DAP],
                        cwd=poc, log_path=os.path.join(poc, "dap-m-guard-host-%s.log" % how))
        s.init = s.c.request("initialize", {"clientID": "atc-dbgm", "adapterID": "lldb-dap", "pathFormat": "path", "linesStartAt1": True, "columnsStartAt1": True})
    else:
        s = Session(poc, "guard-" + how)
    r = {"how": how, "mode": mode, "host": host}
    try:
        cfg = gen_cfg(poc, sdir, "m_spawn")
        s.launch(cfg, [bp], src)
        _, st = s.stopped()
        time.sleep(0.5)
        before = [x for x in proc_rows(tag)] + [x for x in proc_rows("m_group_guard.py")]
        r["before"] = before
        pids = [x["pid"] for x in before]
        if how == "disconnect":
            s.c.request("disconnect", {"terminateDebuggee": True})
        elif how == "kill_adapter":
            s.c.p.kill()
            s.c.p.wait()
            if host:
                s.c.p.stdin.close()  # the editor closes the adapter's pipes when the adapter process dies
        elif how == "close_stdin":
            s.c.p.stdin.close()
        elif how == "kill_debugserver":
            ds = [x for x in proc_rows("debugserver") if x["ppid"] == s.c.p.pid]
            os.kill(ds[0]["pid"], signal.SIGKILL)
        elif how == "owner_gone":
            owner.kill_lock()
        elif how == "exit_parent":
            fr = s.frames(st["body"]["threadId"], 1)[0]
            s.c.request("evaluate", {"expression": "spawned = 0", "frameId": fr["id"], "context": "repl"})
            s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
            s.c.request("continue", {"threadId": st["body"]["threadId"]})
        elif how == "restart":
            n = s.n_events()
            s.c.request("restart", {"arguments": cfg}, timeout=30)
            s.stopped(after=n)
        time.sleep(3)
        left = alive(pids)
        r["left"] = [x for x in before if x["pid"] in left]
        r["ps_after"] = subprocess.run(["ps", "-o", "pid=,ppid=,pgid=,stat=", "-p", ",".join(str(p) for p in pids)], capture_output=True, text=True).stdout.split("\n")
        r["after_all"] = [x for x in proc_rows(tag)] + [x for x in proc_rows("m_group_guard.py")]
    finally:
        for x in proc_rows(tag):
            try:
                os.kill(x["pid"], signal.SIGKILL)
            except ProcessLookupError:
                pass
        if s.c.p.poll() is None:
            try:
                s.c.request("disconnect", {"terminateDebuggee": True}, timeout=5)
            except Exception:
                pass
            s.c.p.kill()
        s.c.p.wait()
        r["owner"] = owner.close()["log"]
        owner.remove()
    return r


SCENARIOS = {
    "disconnect": lambda p: run(p, "disconnect"),
    "disconnect_setsid": lambda p: run(p, "disconnect", "setsid"),
    "kill_adapter": lambda p: run(p, "kill_adapter"),
    "kill_debugserver": lambda p: run(p, "kill_debugserver"),
    "close_stdin": lambda p: run(p, "close_stdin"),
    "exit_parent": lambda p: run(p, "exit_parent"),
    "host_kill_host": lambda p: run(p, "kill_host", host=True),
    "host_owner_gone": lambda p: run(p, "owner_gone", host=True),
    "host_owner_gone_setsid": lambda p: run(p, "owner_gone", "setsid", host=True),
}
for _how in ("disconnect", "kill_adapter", "close_stdin", "kill_debugserver", "owner_gone", "exit_parent", "restart"):
    SCENARIOS["guard_" + _how] = (lambda h: lambda p: run_guard(p, h))(_how)
SCENARIOS["guard_owner_gone_setsid"] = lambda p: run_guard(p, "owner_gone", "setsid")
SCENARIOS["guard_host_owner_gone"] = lambda p: run_guard(p, "owner_gone", host=True)
SCENARIOS["guard_host_kill_host"] = lambda p: run_guard(p, "kill_adapter", host=True)

if __name__ == "__main__":
    poc = os.path.abspath(sys.argv[1])
    for name in sys.argv[2:]:
        res = SCENARIOS[name](poc)
        print(json.dumps({name: res}, ensure_ascii=False, indent=1))
