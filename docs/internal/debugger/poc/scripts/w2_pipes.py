"""DBG0-W2: output limits and named pipe edge cases with gdb -i=dap (Windows only).

Usage: python -I -B w2_pipes.py <poc_dir> [scenario ...]
scenarios: perms finite infinite cancel_connect missing_err missing_in unblock restart
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402
from poc_env import GDB  # noqa: E402
from w2_pipe_server import PipeReader, default_pipe_sddl, current_user_sid, k32  # noqa: E402

LIMIT = 8 * 1024 * 1024


def pipe_names(tag):
    base = r"\\.\pipe\atc-dbg-w2-%s-%s" % (uuid.uuid4().hex[:12], tag)
    return base + "-out", base + "-err"


def session(poc, label, program, args, bps=None, source=None, prog_args=""):
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-w2-pipes-%s.log" % label))
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    seq = c.send("launch", {"program": os.path.join(poc, program), "args": (prog_args + " " + args).strip(), "cwd": poc})
    c.wait_event("initialized")
    if bps:
        c.request("setBreakpoints", {"source": {"path": os.path.join(poc, source)}, "breakpoints": [{"line": b} for b in bps]})
    c.request("configurationDone")
    launch = c.wait_response(seq, 30)
    return c, launch


def finish(c):
    try:
        c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    except TimeoutError:
        pass
    return c.close()


def reader_state(r):
    return {"total": r.total, "retained": len(r.retained), "dropped": r.dropped, "truncated": r.truncated,
            "client_pid": r.client_pid, "events": [e[:2] for e in r.events]}


def debuggee_pid(c):
    for e in c.events:
        if e["event"] == "process":
            return e["body"].get("systemProcessId")
    return None


def s_perms(poc):
    out, _ = pipe_names("perms")
    r = PipeReader(out, LIMIT, start=False)
    res = {"user_sid_prefix": current_user_sid()[:8] + "...", "secure_sddl": r.sddl.replace(current_user_sid(), "<user>")}
    try:
        PipeReader(out, LIMIT, start=False)
        res["second_instance"] = "created (unexpected)"
    except OSError as e:
        res["second_instance"] = "rejected: winerror %s" % getattr(e, "winerror", e)
    r.close()
    res["default_sddl"] = default_pipe_sddl(pipe_names("default")[0]).replace(current_user_sid(), "<user>")
    return res


def s_finite(poc):
    out, err = pipe_names("finite")
    ro, re_ = PipeReader(out, LIMIT), PipeReader(err, LIMIT)
    t0 = time.monotonic()
    c, _ = session(poc, "finite", "w2_bigout.exe", "> %s 2> %s" % (out, err), prog_args="20")
    res = {}
    try:
        _, ev = c.wait_event("exited", 120)
        res["exit"] = ev["body"].get("exitCode")
    except TimeoutError:
        res["exit"] = "TIMEOUT"
    res["seconds"] = round(time.monotonic() - t0, 2)
    ro.done.wait(10), re_.done.wait(10)
    res["gdb_pid"] = c.p.pid
    res["debuggee_pid"] = debuggee_pid(c)
    res["stdout"], res["stderr"] = reader_state(ro), reader_state(re_)
    res["gdb_exit"] = finish(c)
    ro.close(), re_.close()
    return res


def s_infinite(poc):
    out, err = pipe_names("infinite")
    ro, re_ = PipeReader(out, LIMIT), PipeReader(err, LIMIT)
    c, _ = session(poc, "infinite", "flood.exe", "> %s 2> %s" % (out, err))
    res = {}
    time.sleep(2.0)
    res["after_2s_running"] = ro.total
    tid = c.request("threads")["body"]["threads"][0]["id"]
    mark = len(c.events)
    c.request("pause", {"threadId": tid})
    c.wait_event("stopped", 10, after=mark)
    time.sleep(0.3)
    paused_a = ro.total
    time.sleep(1.0)
    res["while_paused_delta"] = ro.total - paused_a
    c.request("continue", {"threadId": tid})
    time.sleep(1.5)
    res["after_continue"] = ro.total
    res["truncated"] = ro.truncated
    res["retained"] = len(ro.retained)
    c.request("terminate", None, timeout=10)
    try:
        c.wait_event("exited", 10)
        res["exited_after_terminate"] = True
    except TimeoutError:
        res["exited_after_terminate"] = False
    ro.done.wait(5)
    res["stdout_events"] = [e[:2] for e in ro.events]
    res["gdb_exit"] = finish(c)
    ro.close(), re_.close()
    time.sleep(0.3)
    res["leftover"] = processes("flood.exe")
    return res


def s_cancel_connect(poc):
    out, _ = pipe_names("cancel")
    r = PipeReader(out, LIMIT)
    time.sleep(0.3)
    t0 = time.monotonic()
    r.cancel()
    r.done.wait(5)
    res = {"cancel_seconds": round(time.monotonic() - t0, 4), "events": [e[:2] for e in r.events]}
    r.close()
    k32.CreateFileW.restype = wt.HANDLE
    k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]
    h = k32.CreateFileW(out, 0x40000000, 0, None, 3, 0, None)
    res["client_open_after_close"] = "opened (unexpected)" if h != wt.HANDLE(-1).value else "failed winerror %d" % ctypes.get_last_error()
    if h != wt.HANDLE(-1).value:
        k32.CloseHandle(h)
    return res


def s_missing(poc, which):
    out, err = pipe_names("missing-" + which)
    ro = PipeReader(out, LIMIT)
    if which == "err":
        args = "< in.txt > %s 2> %s" % (out, err)  # no server for err
    else:
        args = "< no-such-input.txt > %s" % out
    c, launch = session(poc, "missing-" + which, "poc.exe", args)
    res = {"launch": (launch["success"], launch.get("message"))}
    try:
        _, ev = c.wait_event("exited", 10)
        res["exit"] = ev["body"].get("exitCode")
    except TimeoutError:
        res["exit"] = "TIMEOUT"
    res["process_event"] = debuggee_pid(c) is not None
    res["dap_output"] = [o.get("output") for o in c.outputs()][:6]
    time.sleep(0.3)
    res["stdout"] = reader_state(ro)
    res["stdout_text"] = bytes(ro.retained[:120]).decode(errors="replace")
    res["gdb_exit"] = finish(c)
    ro.close()
    return res


def s_unblock(poc):
    out, err = pipe_names("unblock")
    ro, re_ = PipeReader(out, LIMIT), PipeReader(err, LIMIT)
    c, _ = session(poc, "unblock", "poc.exe", "< in.txt > %s 2> %s" % (out, err), bps=[20], source="poc.cpp")
    _, ev = c.wait_event("stopped", 20)
    time.sleep(0.5)
    res = {"connected_before_cancel": [e[0] for e in ro.events]}
    t0 = time.monotonic()
    ro.cancel()
    ro.done.wait(5)
    res["read_cancel_seconds"] = round(time.monotonic() - t0, 4)
    res["stdout_events"] = [e[:2] for e in ro.events]
    ro.close()  # server end closed while the debuggee still holds its client end
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": []})
    mark = len(c.events)
    c.request("continue", {"threadId": ev["body"]["threadId"]})
    try:
        _, ex = c.wait_event("exited", 10, after=mark)
        res["exit_after_stdout_server_closed"] = ex["body"].get("exitCode")
    except TimeoutError:
        res["exit_after_stdout_server_closed"] = "TIMEOUT"
    re_.done.wait(5)
    res["stderr_text"] = bytes(re_.retained).decode(errors="replace")
    res["gdb_exit"] = finish(c)
    re_.close()
    return res


def s_restart(poc):
    out, err = pipe_names("restart")  # fixed names, as in a launch configuration reused by Restart
    res = {"generations": []}
    for gen in (1, 2):
        ro, re_ = PipeReader(out, LIMIT), PipeReader(err, LIMIT)  # owner arms generation `gen`
        c, _ = session(poc, "restart%d" % gen, "poc.exe", "< in.txt > %s 2> %s" % (out, err))
        try:
            c.wait_event("exited", 15)
        except TimeoutError:
            pass
        ro.done.wait(5), re_.done.wait(5)
        res["generations"].append({
            "gen": gen,
            "gdb_pid": c.p.pid,
            "debuggee_pid": debuggee_pid(c),
            "stdout_client_pid": ro.client_pid,
            "stdout": bytes(ro.retained).decode(errors="replace"),
            "stderr_lines": bytes(re_.retained).decode(errors="replace").count("\n"),
        })
        finish(c)
        ro.close(), re_.close()  # generation closed before the next one is armed
    return res


SCENARIOS = {
    "perms": s_perms,
    "finite": s_finite,
    "infinite": s_infinite,
    "cancel_connect": s_cancel_connect,
    "missing_err": lambda poc: s_missing(poc, "err"),
    "missing_in": lambda poc: s_missing(poc, "in"),
    "unblock": s_unblock,
    "restart": s_restart,
}


def main():
    poc = sys.argv[1]
    names = sys.argv[2:] or list(SCENARIOS)
    out = {}
    for name in names:
        try:
            out[name] = SCENARIOS[name](poc)
        except Exception as e:  # noqa: BLE001 - report and continue with the next scenario
            out[name] = {"error": repr(e)}
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
