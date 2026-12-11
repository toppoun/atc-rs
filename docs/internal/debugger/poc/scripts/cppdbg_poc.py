"""DBG0 PoC: drive the VS Code C/C++ extension's adapter (OpenDebugAD7, type cppdbg) directly.

Usage: python -I cppdbg_poc.py <poc_dir> <variant>
variants: rit (client supports runInTerminal, spawned hidden by this script),
          nort (client does not support runInTerminal),
          avoid (runInTerminal + avoidWindowsConsoleRedirection)
"""
import glob
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402

_FOUND = sorted(glob.glob(os.path.expanduser(r"~\.vscode\extensions\ms-vscode.cpptools-*\debugAdapters\bin\OpenDebugAD7.exe")))
ADAPTER = os.environ.get("ATC_DBG0_CPPDBG_ADAPTER") or (_FOUND[-1] if _FOUND else None)
if ADAPTER is None:
    sys.exit("OpenDebugAD7.exe not found; set ATC_DBG0_CPPDBG_ADAPTER")
from poc_env import GDB  # noqa: E402
CREATE_NO_WINDOW = 0x08000000


def main():
    poc, variant = sys.argv[1], sys.argv[2]
    out, err = os.path.join(poc, "cd-out.txt"), os.path.join(poc, "cd-err.txt")
    for p in (out, err):
        if os.path.exists(p):
            os.remove(p)
    c = DapClient([ADAPTER], cwd=poc, log_path=os.path.join(poc, "dap-cppdbg-%s.log" % variant))
    res = {"variant": variant, "adapter": ADAPTER}
    init = c.request(
        "initialize",
        {
            "clientID": "vscode",
            "adapterID": "cppdbg",
            "linesStartAt1": True,
            "columnsStartAt1": True,
            "pathFormat": "path",
            "supportsVariableType": True,
            "supportsVariablePaging": True,
            "supportsRunInTerminalRequest": variant != "nort",
        },
        timeout=60,
    )
    res["init_success"] = init["success"]
    config = {
        "name": "poc",
        "type": "cppdbg",
        "request": "launch",
        "program": os.path.join(poc, "poc.exe"),
        "args": ["<", "in.txt", ">", "cd-out.txt", "2>", "cd-err.txt"],
        "cwd": poc,
        "MIMode": "gdb",
        "miDebuggerPath": GDB,
        "externalConsole": False,
        "stopAtEntry": False,
        "setupCommands": [{"text": "-enable-pretty-printing", "ignoreFailures": True}],
    }
    if variant == "avoid":
        config["avoidWindowsConsoleRedirection"] = True
    seq = c.send("launch", config)
    spawned = []
    deadline = time.monotonic() + 30
    launched = None
    initialized = False
    while time.monotonic() < deadline:
        with c.cv:
            pending = list(c.reverse_requests)
            c.reverse_requests.clear()
        for rq in pending:
            res.setdefault("reverse_requests", []).append({"command": rq["command"], "arguments": rq.get("arguments")})
            if rq["command"] == "runInTerminal":
                a = rq["arguments"]
                env = dict(os.environ)
                for k, v in (a.get("env") or {}).items():
                    if v is None:
                        env.pop(k, None)
                    else:
                        env[k] = v
                p = subprocess.Popen(a["args"], cwd=a.get("cwd") or None, env=env, creationflags=CREATE_NO_WINDOW,
                                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                spawned.append(p)
                c.respond(rq, True, {"processId": p.pid})
            else:
                c.respond(rq, False, message="unsupported in PoC")
        if not initialized:
            try:
                c.wait_event("initialized", 0.2)
                initialized = True
                bp = c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": [{"line": 20}]})
                res["setBreakpoints"] = bp.get("body")
                c.request("configurationDone")
            except TimeoutError:
                pass
        if seq in c.responses:
            launched = c.responses[seq]
            break
        time.sleep(0.1)
    res["launch"] = None if launched is None else (launched["success"], launched.get("message"))
    try:
        _, ev = c.wait_event("stopped", 30)
        tid = ev["body"]["threadId"]
        st = c.request("stackTrace", {"threadId": tid, "levels": 5})["body"]["stackFrames"]
        res["stopped"] = (ev["body"].get("reason"), [(f["name"], f.get("line")) for f in st[:2]])
        scopes = c.request("scopes", {"frameId": st[0]["id"]})["body"]["scopes"]
        loc = c.request("variables", {"variablesReference": scopes[0]["variablesReference"]})
        res["locals_success"] = loc["success"]
        res["locals"] = [(v["name"], v["value"], v.get("variablesReference")) for v in loc.get("body", {}).get("variables", [])]
        for v in loc.get("body", {}).get("variables", []):
            if v["name"] == "a" and v.get("variablesReference"):
                ch = c.request("variables", {"variablesReference": v["variablesReference"]})
                res["a_children"] = [(x["name"], x["value"]) for x in ch["body"]["variables"]][:8]
        e = c.request("evaluate", {"expression": "a[2]", "frameId": st[0]["id"], "context": "watch"})
        res["eval_a2"] = e.get("body", {}).get("result") if e["success"] else e.get("message")
        res["files_while_stopped"] = {os.path.basename(p): (open(p, "rb").read().decode() if os.path.exists(p) else None) for p in (out, err)}
        c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": []})
        before = len(c.events)
        c.request("continue", {"threadId": tid})
        _, ex = c.wait_event("exited", 20, after=before)
        res["exited"] = ex["body"]
    except (TimeoutError, KeyError, IndexError) as e:
        res["error"] = repr(e)
    time.sleep(0.5)
    res["files_final"] = {os.path.basename(p): (open(p, "rb").read().decode() if os.path.exists(p) else None) for p in (out, err)}
    res["output_events"] = [(o.get("category"), o.get("output")) for o in c.outputs()][-12:]
    try:
        c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    except TimeoutError:
        pass
    res["adapter_exit"] = c.close(timeout=15)
    for p in spawned:
        try:
            p.wait(5)
        except subprocess.TimeoutExpired:
            p.kill()
    time.sleep(0.5)
    res["leftover"] = {name: processes(name) for name in ("poc.exe", "gdb.exe", "WindowsDebugLauncher.exe", "OpenDebugAD7.exe")}
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(res, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
