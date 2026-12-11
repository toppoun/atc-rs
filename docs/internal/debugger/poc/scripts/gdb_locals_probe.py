"""DBG0 PoC: isolate which local breaks the Locals scope in gdb -i=dap."""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402

from poc_env import GDB  # noqa: E402


def main():
    poc = sys.argv[1]
    line = int(sys.argv[2]) if len(sys.argv) > 2 else 15
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-locals-%d.log" % line))
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path", "supportsVariablePaging": True})
    seq = c.send("launch", {"program": os.path.join(poc, "poc.exe"), "args": "< in.txt > out.txt 2> err.txt", "cwd": poc})
    c.wait_event("initialized")
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "poc.cpp")}, "breakpoints": [{"line": line}]})
    c.request("configurationDone")
    c.wait_response(seq, 30)
    _, ev = c.wait_event("stopped", 30)
    tid = ev["body"]["threadId"]
    frame = c.request("stackTrace", {"threadId": tid})["body"]["stackFrames"][0]
    scope = c.request("scopes", {"frameId": frame["id"]})["body"]["scopes"][0]
    out = {"line": frame["line"], "scope": scope["name"], "namedVariables": scope.get("namedVariables"), "items": []}
    for i in range(scope.get("namedVariables", 0)):
        r = c.request("variables", {"variablesReference": scope["variablesReference"], "start": i, "count": 1})
        if r["success"]:
            v = r["body"]["variables"][0]
            out["items"].append((i, v["name"], v.get("type"), v["value"], v["variablesReference"], v.get("indexedVariables")))
        else:
            out["items"].append((i, "ERROR", r.get("message")))
    for expr in ["rest", "a", "dp", "dp[1]", "sum"]:
        r = c.request("evaluate", {"expression": expr, "frameId": frame["id"], "context": "watch"})
        out["eval_" + expr] = (r["success"], r.get("body", {}).get("result"), r.get("message"), r.get("body", {}).get("variablesReference"), r.get("body", {}).get("indexedVariables"))
    c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    c.close()
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
