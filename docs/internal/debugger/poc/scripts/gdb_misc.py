"""DBG0 PoC: buffering, pause, restart-as-new-session, input bytes, unicode paths.

Usage: python -I gdb_misc.py <poc_dir> <scenario>
"""
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402

from poc_env import GDB  # noqa: E402


def session(poc, name, program, args, cwd, bps=None, source=None):
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-misc-%s.log" % name))
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path", "supportsVariablePaging": True})
    seq = c.send("launch", {"program": program, "args": args, "cwd": cwd})
    c.wait_event("initialized")
    if bps:
        c.request("setBreakpoints", {"source": {"path": source}, "breakpoints": [{"line": l} for l in bps]})
    c.request("configurationDone")
    launch = c.wait_response(seq, 30)
    return c, launch


def read(p):
    return open(p, "rb").read() if os.path.exists(p) else None


def clean(*paths):
    for p in paths:
        if os.path.exists(p):
            os.remove(p)


def buffering(poc):
    out, err = os.path.join(poc, "fast-out.txt"), os.path.join(poc, "fast-err.txt")
    clean(out, err)
    c, _ = session(poc, "buffering", os.path.join(poc, "fastio.exe"), "< in.txt > fast-out.txt 2> fast-err.txt", poc, [12], os.path.join(poc, "fastio.cpp"))
    snaps = []
    _, ev = c.wait_event("stopped", 20)
    snaps.append((read(out), read(err)))  # i = 0, before any output
    before = len(c.events)
    c.request("continue", {"threadId": ev["body"]["threadId"]})
    c.wait_event("stopped", 20, after=before)
    snaps.append((read(out), read(err)))  # i = 1, iteration 0 printed to cout, cerr, printf
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "fastio.cpp")}, "breakpoints": []})
    before = len(c.events)
    tid = c.request("threads")["body"]["threads"][0]["id"]
    c.request("continue", {"threadId": tid})
    c.wait_event("exited", 20, after=before)
    time.sleep(0.2)
    snaps.append((read(out), read(err)))
    c.request("disconnect", {}, timeout=10)
    c.close()
    return {"scenario": "buffering(sync_with_stdio(false) + printf)", "snapshots(out,err)": [((a or b"").decode(), (b or b"").decode()) for a, b in snaps]}


def pause(poc):
    c, _ = session(poc, "pause", os.path.join(poc, "spin.exe"), "", poc)
    time.sleep(1.0)
    tid = c.request("threads")["body"]["threads"][0]["id"]
    before = len(c.events)
    r = c.request("pause", {"threadId": tid})
    _, ev = c.wait_event("stopped", 10, after=before)
    frames = c.request("stackTrace", {"threadId": ev["body"].get("threadId", tid)})["body"]["stackFrames"]
    res = {"scenario": "pause", "pause_success": r["success"], "stopped": ev["body"], "frames": [(f.get("name"), f.get("line")) for f in frames[:4]]}
    threads = c.request("threads")["body"]["threads"]
    res["threads"] = [(t["id"], t["name"]) for t in threads]
    c.request("terminate", None, timeout=10)
    try:
        c.wait_event("exited", 10)
        res["exited"] = True
    except TimeoutError:
        res["exited"] = False
    c.request("disconnect", {}, timeout=10)
    res["gdb_exit"] = c.close()
    time.sleep(0.5)
    res["leftover"] = processes("spin.exe")
    return res


def restart(poc):
    """Restart emulated as terminate + new launch (GDB does not offer supportsRestartRequest)."""
    res = {"scenario": "restart_as_new_session"}
    outs = []
    for k in range(2):
        out = os.path.join(poc, "restart-%d-out.txt" % k)
        clean(out)
        c, _ = session(poc, "restart%d" % k, os.path.join(poc, "poc.exe"), "< in.txt > restart-%d-out.txt" % k, poc, [20], os.path.join(poc, "poc.cpp"))
        _, ev = c.wait_event("stopped", 20)
        frame = c.request("stackTrace", {"threadId": ev["body"]["threadId"]})["body"]["stackFrames"][0]
        n = c.request("evaluate", {"expression": "n", "frameId": frame["id"], "context": "watch"})["body"]["result"]
        a0 = c.request("evaluate", {"expression": "a[0]", "frameId": frame["id"], "context": "watch"})
        a0 = c.request("evaluate", {"expression": "*&a[0]", "frameId": frame["id"], "context": "watch"})["body"]["result"]
        if k == 0:
            c.request("terminate", None, timeout=10)
            c.wait_event("exited", 10)
        else:
            c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": []})
            before = len(c.events)
            c.request("continue", {"threadId": ev["body"]["threadId"]})
            c.wait_event("exited", 10, after=before)
        c.request("disconnect", {}, timeout=10)
        c.close()
        time.sleep(0.2)
        outs.append({"n": n, "a0": a0, "out": (read(out) or b"").decode()})
    res["sessions"] = outs
    res["leftover"] = processes("poc.exe")
    return res


def bytes_exact(poc):
    res = {"scenario": "input_bytes"}
    sub = os.path.join(poc, "入力 テスト")
    cases = [("in.txt", poc), (os.path.join(sub, "sample 1.in"), poc), ("ctrlz.in", poc)]
    for infile, cwd in cases:
        out = os.path.join(poc, "bytes-out.txt")
        clean(out)
        quoted = '"%s"' % infile if " " in infile else infile
        c, _ = session(poc, "bytes", os.path.join(poc, "bytes.exe"), "< %s > bytes-out.txt" % quoted, cwd)
        try:
            _, ev = c.wait_event("exited", 15)
            code = ev["body"].get("exitCode")
        except TimeoutError:
            code = "TIMEOUT"
        c.request("disconnect", {}, timeout=10)
        c.close()
        with open(os.path.join(cwd, infile), "rb") as f:
            data = f.read()
        pipe = subprocess.run([os.path.join(poc, "bytes.exe")], input=data, capture_output=True).stdout
        res[os.path.basename(infile)] = {
            "file_len": len(data),
            "debug_redirect": (read(out) or b"").decode().strip(),
            "plain_pipe": pipe.decode().strip(),
            "exit": code,
        }
    return res


def unicode_paths(poc):
    sub = os.path.join(poc, "入力 テスト")
    out, err = os.path.join(sub, "out 1.txt"), os.path.join(sub, "err 1.txt")
    clean(out, err)
    args = '< "%s" > "%s" 2> "%s"' % (os.path.join(sub, "sample 1.in"), out, err)
    c, launch = session(poc, "unicode", os.path.join(sub, "poc 2.exe"), args, sub, [20], os.path.join(sub, "poc.cpp"))
    res = {"scenario": "unicode_and_space_paths", "args": args, "launch": launch["success"]}
    try:
        _, ev = c.wait_event("stopped", 20)
        frame = c.request("stackTrace", {"threadId": ev["body"]["threadId"]})["body"]["stackFrames"][0]
        res["stopped_at"] = (frame["line"], frame.get("source", {}).get("path"))
        res["n"] = c.request("evaluate", {"expression": "n", "frameId": frame["id"], "context": "watch"})["body"]["result"]
        c.request("setBreakpoints", {"source": {"path": os.path.join(sub, "poc.cpp")}, "breakpoints": []})
        before = len(c.events)
        c.request("continue", {"threadId": ev["body"]["threadId"]})
        _, ex = c.wait_event("exited", 15, after=before)
        res["exit"] = ex["body"]
    except TimeoutError as e:
        res["error"] = str(e)
        res["events"] = [(e["event"], e.get("body")) for e in c.events if e["event"] in ("output", "exited", "stopped")]
    c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    c.close()
    time.sleep(0.2)
    res["out"] = (read(out) or b"").decode()
    res["err"] = (read(err) or b"").decode()
    return res


def unicode_source(poc):
    sub = os.path.join(poc, "入力 テスト")
    clean(os.path.join(poc, "us-out.txt"))
    c, _ = session(poc, "usrc", os.path.join(poc, "poc_usrc.exe"), "< in.txt > us-out.txt", poc, [20], os.path.join(sub, "poc.cpp"))
    res = {"scenario": "unicode_source_path_breakpoint"}
    try:
        _, ev = c.wait_event("stopped", 20)
        frame = c.request("stackTrace", {"threadId": ev["body"]["threadId"]})["body"]["stackFrames"][0]
        res["stopped"] = (ev["body"].get("reason"), frame["line"], frame.get("source", {}).get("path"))
    except TimeoutError as e:
        res["error"] = str(e)
        res["bp_events"] = [e.get("body") for e in c.events if e["event"] in ("breakpoint", "output", "exited")]
    c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    c.close()
    return res


def main():
    poc, which = sys.argv[1], sys.argv[2]
    fn = {"buffering": buffering, "pause": pause, "restart": restart, "bytes": bytes_exact, "unicode": unicode_paths, "usrc": unicode_source}[which]
    print(json.dumps(fn(poc), ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
