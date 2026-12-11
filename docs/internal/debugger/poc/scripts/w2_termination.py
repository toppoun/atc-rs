"""DBG0-W2: session end and resource recovery without an editor (Windows only).

Usage: python -I -B w2_termination.py <poc_dir> [scenario ...]
Needs w2_spawnchild.exe and w2_grandchild.exe (a copy of spin.exe) in <poc_dir>.
scenarios: direct_terminate direct_kill_gdb host_kill_host host_terminate launch_cancel owner_crash
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import shutil
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402
from poc_env import GDB  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
PY = sys.executable
k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]
BP_SPAWN = 18


def adapter_cmd(host, lock=None):
    gdb = [GDB, "-q", "-i=dap"]
    if not host:
        return gdb
    return [PY, "-I", "-B", "-u", os.path.join(HERE, "w2_adapter_host.py"), *(["--lock", lock] if lock else []), *gdb]


def start_spawnchild(poc, host, lock=None):
    c = DapClient(adapter_cmd(host, lock), cwd=poc)
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    seq = c.send("launch", {"program": os.path.join(poc, "w2_spawnchild.exe"), "args": '"%s"' % os.path.join(poc, "w2_grandchild.exe"), "cwd": poc})
    c.wait_event("initialized")
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "w2_spawnchild.cpp")}, "breakpoints": [{"line": BP_SPAWN}]})
    c.request("configurationDone")
    c.wait_response(seq, 30)
    c.wait_event("stopped", 20)
    return c


def snapshot():
    return {name: len(processes(name)) for name in ("gdb.exe", "w2_spawnchild.exe", "w2_grandchild.exe")}


def cleanup_grandchildren():
    # Only processes this PoC started: the uniquely named copy in the PoC directory.
    subprocess.run(["taskkill", "/F", "/IM", "w2_grandchild.exe"], capture_output=True)


def can_open_exclusive(path):
    h = k32.CreateFileW(path, 0x40000000, 0, None, 4, 0x80, None)
    if h == wt.HANDLE(-1).value:
        return False, ctypes.get_last_error()
    k32.CloseHandle(h)
    return True, 0


def try_delete(path):
    try:
        os.remove(path)
        return "deleted"
    except OSError as e:
        return "kept (winerror %s)" % getattr(e, "winerror", e)


def s_direct(poc, how):
    c = start_spawnchild(poc, host=False)
    res = {"while_stopped": snapshot()}
    if how == "terminate":
        c.request("terminate", None, timeout=10)
        try:
            c.request("disconnect", {}, timeout=10)
        except TimeoutError:
            pass
        c.close()
    else:
        c.p.kill()
        c.p.wait()
    time.sleep(1.0)
    res["after"] = snapshot()
    cleanup_grandchildren()
    return res


def s_host(poc, how):
    c = start_spawnchild(poc, host=True)
    res = {"while_stopped": snapshot()}
    if how == "kill_host":
        c.p.kill()  # the adapter host (the process the editor started) dies abruptly
        c.p.wait()
    else:
        c.request("terminate", None, timeout=10)
        try:
            c.request("disconnect", {}, timeout=10)
        except TimeoutError:
            pass
        res["host_exit"] = c.close()
    time.sleep(1.0)
    res["after"] = snapshot()
    cleanup_grandchildren()
    return res


def s_launch_cancel(poc):
    res = {}
    for stage in ("before_configurationDone", "right_after_configurationDone"):
        c = DapClient([GDB, "-q", "-i=dap"], cwd=poc)
        c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
        c.send("launch", {"program": os.path.join(poc, "spin.exe"), "args": "", "cwd": poc})
        c.wait_event("initialized")
        if stage == "right_after_configurationDone":
            c.send("configurationDone")
        r = c.request("disconnect", {"terminateDebuggee": True}, timeout=15)
        code = c.close()
        time.sleep(0.8)
        res[stage] = {"disconnect": r["success"], "gdb_exit": code, "spin_left": len(processes("spin.exe"))}
    return res


def s_owner_crash(poc):
    session = os.path.join(poc, "session-%s" % uuid.uuid4().hex[:8])
    os.makedirs(session)
    exe = os.path.join(session, "main.exe")
    shutil.copyfile(os.path.join(poc, "poc.exe"), exe)
    tag = uuid.uuid4().hex[:12]
    out, err = r"\\.\pipe\atc-dbg-w2-%s-out" % tag, r"\\.\pipe\atc-dbg-w2-%s-err" % tag
    owner = subprocess.Popen([PY, "-I", "-B", "-u", os.path.join(HERE, "w2_owner.py"), session, out, err], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    assert owner.stdout.readline().strip() == b"ready"
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc)
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    seq = c.send("launch", {"program": exe, "args": '< in.txt > %s 2> %s' % (out, err), "cwd": poc})
    c.wait_event("initialized")
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": [{"line": 20}]})
    c.request("configurationDone")
    c.wait_response(seq, 30)
    _, ev = c.wait_event("stopped", 20)
    res = {"owner_lock_while_owner_alive": can_open_exclusive(os.path.join(session, "owner.lock"))[0]}
    owner.kill()  # the owner (atc-rs stand-in) dies abruptly
    owner.wait()
    time.sleep(0.5)
    res["owner_lock_after_owner_killed"] = can_open_exclusive(os.path.join(session, "owner.lock"))[0]
    res["debuggee_alive_after_owner_killed"] = len(processes("main.exe")) > 0
    res["delete_exe_while_debuggee_alive"] = try_delete(exe)
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": []})
    mark = len(c.events)
    c.request("continue", {"threadId": ev["body"]["threadId"]})
    try:
        _, ex = c.wait_event("exited", 10, after=mark)
        res["debuggee_exit_after_continue"] = ex["body"].get("exitCode")
    except TimeoutError:
        res["debuggee_exit_after_continue"] = "TIMEOUT"
    try:
        c.request("disconnect", {}, timeout=10)
    except TimeoutError:
        pass
    c.close()
    time.sleep(0.5)
    res["delete_exe_after_session_end"] = try_delete(exe) if os.path.exists(exe) else "already deleted"
    shutil.rmtree(session, ignore_errors=True)
    return res


SCENARIOS = {
    "direct_terminate": lambda poc: s_direct(poc, "terminate"),
    "direct_kill_gdb": lambda poc: s_direct(poc, "kill"),
    "host_kill_host": lambda poc: s_host(poc, "kill_host"),
    "host_terminate": lambda poc: s_host(poc, "terminate"),
    "launch_cancel": s_launch_cancel,
    "owner_crash": s_owner_crash,
}


def main():
    poc = sys.argv[1]
    names = sys.argv[2:] or list(SCENARIOS)
    out = {}
    for name in names:
        try:
            out[name] = SCENARIOS[name](poc)
        except Exception as e:  # noqa: BLE001
            out[name] = {"error": repr(e)}
            cleanup_grandchildren()
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
