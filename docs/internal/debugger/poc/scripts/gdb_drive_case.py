"""DBG0 PoC: does gdb -i=dap resolve a breakpoint whose path uses a lowercase drive letter?"""
import json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient
from poc_env import GDB  # noqa: E402
poc = sys.argv[1]
res = {}
for label, path in [("upper_backslash", os.path.join(poc, "poc.cpp")),
                    ("lower_backslash", "c" + os.path.join(poc, "poc.cpp")[1:]),
                    ("upper_forward", os.path.join(poc, "poc.cpp").replace("\\", "/")),
                    ("lower_forward", ("c" + os.path.join(poc, "poc.cpp")[1:]).replace("\\", "/"))]:
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc)
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    seq = c.send("launch", {"program": os.path.join(poc, "poc.exe"), "args": "< in.txt > dc-out.txt", "cwd": poc})
    c.wait_event("initialized")
    c.request("setBreakpoints", {"source": {"path": path}, "breakpoints": [{"line": 20}]})
    c.request("configurationDone")
    c.wait_response(seq, 30)
    try:
        _, ev = c.wait_event("stopped", 10)
        res[label] = ("stopped", ev["body"].get("reason"))
    except TimeoutError:
        res[label] = ("not stopped", [e["event"] for e in c.events if e["event"] in ("exited",)])
    c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    c.close()
print(json.dumps(res, indent=1))
