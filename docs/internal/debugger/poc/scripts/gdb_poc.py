"""DBG0 PoC: drive GDB's native DAP interpreter (gdb -i=dap) directly.

Usage: python -I gdb_poc.py <poc_dir> <scenario>
Not product code. Writes DAP logs next to the PoC files.
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402

from poc_env import GDB  # noqa: E402
BP_LINE = 20


def start(poc, label, extra_gdb_args=()):
    log = os.path.join(poc, "dap-%s.log" % label)
    client = DapClient([GDB, "-q", "-i=dap", *extra_gdb_args], cwd=poc, log_path=log)
    init = client.request(
        "initialize",
        {
            "clientID": "atc-dbg0-poc",
            "adapterID": "gdb",
            "linesStartAt1": True,
            "columnsStartAt1": True,
            "pathFormat": "path",
            "supportsVariableType": True,
            "supportsVariablePaging": True,
            "supportsRunInTerminalRequest": False,
        },
    )
    return client, init


def launch(client, program, args, cwd, source, lines, stop_main=False):
    launch_seq = client.send(
        "launch",
        {
            "program": program,
            "args": args,
            "cwd": cwd,
            "stopAtBeginningOfMainSubprogram": stop_main,
        },
    )
    client.wait_event("initialized")
    bp = client.request(
        "setBreakpoints",
        {"source": {"path": source}, "breakpoints": [{"line": line} for line in lines]},
    )
    client.request("configurationDone")
    launched = client.wait_response(launch_seq, 30)
    return bp, launched


def top_frame(client, thread_id):
    st = client.request("stackTrace", {"threadId": thread_id, "startFrame": 0, "levels": 20})
    return st["body"]["stackFrames"]


def locals_of(client, frame_id):
    scopes = client.request("scopes", {"frameId": frame_id})["body"]["scopes"]
    result = {}
    for scope in scopes:
        if scope.get("presentationHint") == "registers":
            continue
        vars_ = client.request("variables", {"variablesReference": scope["variablesReference"]})
        if vars_["success"]:
            result[scope["name"]] = vars_["body"]["variables"]
            continue
        # Whole-scope request failed (e.g. one bad pretty-printer); fall back to one by one.
        result[scope["name"] + " (whole request error)"] = [{"name": "<error>", "value": vars_.get("message"), "variablesReference": 0}]
        items = []
        for i in range(scope.get("namedVariables", 0)):
            r = client.request("variables", {"variablesReference": scope["variablesReference"], "start": i, "count": 1})
            if r["success"]:
                items.extend(r["body"]["variables"])
            else:
                items.append({"name": "#%d" % i, "value": "ERROR: " + r.get("message", ""), "variablesReference": 0})
        result[scope["name"]] = items
    return scopes, result


def find(vars_, name):
    for v in vars_:
        if v["name"] == name:
            return v
    return None


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except FileNotFoundError:
        return None


def scenario_full(poc, label, program, args, cwd, outputs):
    """Breakpoint, step, variables, evaluate, output buffering, exit."""
    report = {"label": label, "args": args}
    for path in outputs:
        if path and os.path.exists(path):
            os.remove(path)
    client, init = start(poc, label)
    caps = init["body"]
    report["capabilities"] = sorted(k for k, v in caps.items() if v is True)
    bp, launched = launch(client, program, args, cwd, os.path.join(poc, "poc.cpp"), [BP_LINE])
    report["setBreakpoints"] = bp["body"]
    report["launch_success"] = launched["success"]
    idx, stopped = client.wait_event("stopped", 30)
    report["stopped1"] = stopped["body"]
    tid = stopped["body"].get("threadId") or client.request("threads")["body"]["threads"][0]["id"]
    frames = top_frame(client, tid)
    report["frame1"] = {k: frames[0].get(k) for k in ("name", "line")}
    report["frame1_source"] = frames[0].get("source", {}).get("path")
    scopes, locs = locals_of(client, frames[0]["id"])
    report["scopes"] = [(s["name"], s.get("presentationHint")) for s in scopes]
    flat = [v for vs in locs.values() for v in vs]
    report["locals"] = [(v["name"], v.get("type"), v["value"], v["variablesReference"], v.get("indexedVariables")) for v in flat]
    a = find(flat, "a")
    if a and a["variablesReference"]:
        page = client.request("variables", {"variablesReference": a["variablesReference"], "start": 1, "count": 2})
        report["a_page_1_2"] = [(v["name"], v["value"]) for v in page["body"]["variables"]]
        whole = client.request("variables", {"variablesReference": a["variablesReference"]})
        report["a_all"] = [(v["name"], v["value"]) for v in whole["body"]["variables"]]
    dp = find(flat, "dp")
    if dp and dp["variablesReference"]:
        rows = client.request("variables", {"variablesReference": dp["variablesReference"]})["body"]["variables"]
        report["dp_rows"] = [(v["name"], v["value"], v["variablesReference"]) for v in rows]
        if rows and rows[1]["variablesReference"]:
            row1 = client.request("variables", {"variablesReference": rows[1]["variablesReference"]})
            report["dp_row1"] = [(v["name"], v["value"]) for v in row1["body"]["variables"]]
    evals = {}
    for expr in ["sum", "a[2]", "dp[0][0]", "i", "n * 2", "a.size()", "a"]:
        r = client.request("evaluate", {"expression": expr, "frameId": frames[0]["id"], "context": "watch"})
        evals[expr] = r["body"]["result"] if r["success"] else ("ERROR: " + r.get("message", ""))
    report["evaluate_watch"] = evals
    stale_ref = a["variablesReference"] if a else None

    # stepIn into add() first, read its frame, then stepOut back to main.
    before = len(client.events)
    client.request("stepIn", {"threadId": tid})
    _, ev = client.wait_event("stopped", 20, after=before)
    fs = top_frame(client, tid)
    report["stepIn_add"] = (ev["body"]["reason"], [(f.get("name"), f.get("line")) for f in fs])
    before = len(client.events)
    r = client.request("stepOut", {"threadId": tid})
    _, ev = client.wait_event("stopped", 20, after=before)
    report["stepOut_add"] = (r["success"], ev["body"]["reason"], [(f.get("name"), f.get("line")) for f in top_frame(client, tid)])
    # Step over 3 lines and check the line after each stop.
    lines = []
    for _ in range(3):
        before = len(client.events)
        client.request("next", {"threadId": tid})
        _, ev = client.wait_event("stopped", 20, after=before)
        lines.append((ev["body"]["reason"], top_frame(client, tid)[0]["line"]))
    report["next_lines"] = lines
    # stepIn into operator<< (libstdc++ without sources) then stepOut
    before = len(client.events)
    client.request("stepIn", {"threadId": tid})
    _, ev = client.wait_event("stopped", 20, after=before)
    f = top_frame(client, tid)[0]
    report["stepIn"] = (ev["body"]["reason"], f.get("name"), f.get("line"))
    before = len(client.events)
    r = client.request("stepOut", {"threadId": tid})
    if r["success"]:
        _, ev = client.wait_event("stopped", 20, after=before)
        f = top_frame(client, tid)[0]
        report["stepOut"] = (ev["body"]["reason"], f.get("name"), f.get("line"))
    else:
        report["stepOut"] = ("ERROR", r.get("message"))

    # Output files while stopped (buffering check).
    report["while_stopped_files"] = {os.path.basename(p): read(p) for p in outputs if p}
    report["while_stopped_output_events"] = [o.get("output") for o in client.outputs()]

    # Continue to the second hit, then check stale variablesReference.
    before = len(client.events)
    client.request("continue", {"threadId": tid})
    _, ev = client.wait_event("stopped", 20, after=before)
    frames = top_frame(client, tid)
    report["stopped2_line"] = frames[0]["line"]
    if stale_ref:
        r = client.request("variables", {"variablesReference": stale_ref})
        report["stale_ref_after_continue"] = (r["success"], r.get("message"), [(v["name"], v["value"]) for v in r.get("body", {}).get("variables", [])][:3])
    r = client.request("evaluate", {"expression": "i", "frameId": frames[0]["id"], "context": "watch"})
    report["i_at_second_stop"] = r["body"]["result"] if r["success"] else r.get("message")

    # Clear breakpoints and run to the end.
    client.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": []})
    before = len(client.events)
    client.request("continue", {"threadId": tid})
    try:
        _, ev = client.wait_event("exited", 20, after=before)
        report["exited"] = ev["body"]
    except TimeoutError:
        report["exited"] = "TIMEOUT"
    try:
        client.wait_event("terminated", 10, after=before)
        report["terminated_event"] = True
    except TimeoutError:
        report["terminated_event"] = False
    time.sleep(0.3)
    report["final_files"] = {os.path.basename(p): read(p) for p in outputs if p}
    report["output_events"] = [(o.get("category"), o.get("output")) for o in client.outputs()]
    client.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    report["gdb_exit"] = client.close()
    report["gdb_stderr"] = "".join(client.stderr_lines)[-500:]
    report["leftover_poc"] = processes(os.path.basename(program))
    return report


def scenario_kill(poc, label, mode):
    """Stop at a breakpoint, then end the session in different ways and check reaping."""
    report = {"label": label, "mode": mode}
    client, _ = start(poc, label)
    out = os.path.join(poc, "kill-out.txt")
    launch(client, os.path.join(poc, "poc.exe"), "< in.txt > kill-out.txt", poc, os.path.join(poc, "poc.cpp"), [BP_LINE])
    client.wait_event("stopped", 30)
    report["running_before"] = processes("poc.exe")
    if mode == "terminate":
        r = client.request("terminate", None, timeout=10)
        report["terminate_response"] = r["success"]
        try:
            client.wait_event("exited", 10)
            report["exited_event"] = True
        except TimeoutError:
            report["exited_event"] = False
        client.request("disconnect", {}, timeout=10)
        report["gdb_exit"] = client.close()
    elif mode == "disconnect":
        r = client.request("disconnect", {"terminateDebuggee": True}, timeout=10)
        report["disconnect_response"] = r["success"]
        report["gdb_exit"] = client.close()
    elif mode == "kill_gdb":
        client.p.kill()
        report["gdb_exit"] = client.p.wait()
    elif mode == "close_stdin":
        report["gdb_exit"] = client.close(timeout=15)
    time.sleep(1.0)
    report["running_after"] = processes("poc.exe")
    report["out_after"] = read(out)
    return report


def scenario_pause(poc, label):
    """Run a program that waits forever on stdin from a FIFO-less source: use no redirection."""
    report = {"label": label}
    client, _ = start(poc, label)
    launch(client, os.path.join(poc, "poc.exe"), [], poc, os.path.join(poc, "poc.cpp"), [])
    time.sleep(1.5)
    report["events"] = [(e["event"], e.get("body")) for e in client.events]
    client.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    report["gdb_exit"] = client.close()
    report["leftover"] = processes("poc.exe")
    return report


def scenario_bytes(poc, label, infile):
    report = {"label": label}
    out = os.path.join(poc, "bytes-out.txt")
    if os.path.exists(out):
        os.remove(out)
    client, _ = start(poc, label)
    launch(client, os.path.join(poc, "bytes.exe"), '< "%s" > bytes-out.txt' % infile, poc, os.path.join(poc, "bytes.cpp"), [])
    try:
        client.wait_event("exited", 20)
    except TimeoutError:
        report["exited"] = "TIMEOUT"
    client.request("disconnect", {}, timeout=10)
    client.close()
    report["debug_run"] = read(out)
    import subprocess

    with open(os.path.join(poc, infile), "rb") as f:
        data = f.read()
    report["pipe_run"] = subprocess.run([os.path.join(poc, "bytes.exe")], input=data, capture_output=True).stdout
    report["input_len"] = len(data)
    return report


def main():
    poc = sys.argv[1]
    which = sys.argv[2]
    results = []
    prog = os.path.join(poc, "poc.exe")
    if which == "redirect":
        results.append(
            scenario_full(
                poc,
                "redirect",
                prog,
                "< in.txt > out.txt 2> err.txt",
                poc,
                [os.path.join(poc, "out.txt"), os.path.join(poc, "err.txt")],
            )
        )
    elif which == "noredirect":
        results.append(scenario_full(poc, "noredirect", prog, [], poc, []))
    elif which == "stdin_only":
        results.append(scenario_full(poc, "stdin_only", prog, "< in.txt", poc, []))
    elif which == "unicode":
        sub = os.path.join(poc, "入力 テスト")
        results.append(
            scenario_full(
                poc,
                "unicode",
                os.path.join(sub, "poc 2.exe"),
                '< "%s" > "%s" 2> "%s"' % (os.path.join(sub, "sample 1.in"), os.path.join(sub, "out 1.txt"), os.path.join(sub, "err 1.txt")),
                sub,
                [os.path.join(sub, "out 1.txt"), os.path.join(sub, "err 1.txt")],
            )
        )
    elif which.startswith("kill_"):
        results.append(scenario_kill(poc, which, which[5:]))
    elif which == "pause":
        results.append(scenario_pause(poc, which))
    elif which == "bytes":
        results.append(scenario_bytes(poc, which, sys.argv[3]))
    print(json.dumps(results, ensure_ascii=False, indent=1, default=lambda b: b.decode("utf-8", "replace") if isinstance(b, bytes) else str(b)))


if __name__ == "__main__":
    main()
