"""DBG0 PoC: breakpoint by basename when the source path is non-ASCII (GDB on Windows)."""
import json, os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient
from poc_env import GDB  # noqa: E402
poc = sys.argv[1]
c = DapClient([GDB, "-q", "-iex", "set host-charset UTF-8", "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-utf8.log"))
c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
seq = c.send("launch", {"program": os.path.join(poc, "poc_usrc.exe"), "args": "< in.txt > bn-out.txt", "cwd": poc})
c.wait_event("initialized")
bp = c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "入力 テスト", "poc.cpp")}, "breakpoints": [{"line": 20}]})
c.request("configurationDone")
c.wait_response(seq, 30)
res = {"bp": bp["body"]}
try:
    _, ev = c.wait_event("stopped", 20)
    st = c.request("stackTrace", {"threadId": ev["body"]["threadId"]})["body"]["stackFrames"][0]
    res["stopped"] = (ev["body"].get("reason"), st["line"], st.get("source"))
    res["source_exists"] = os.path.exists(st.get("source", {}).get("path", ""))
except TimeoutError as e:
    res["error"] = str(e)
res["bp_events"] = [e["body"] for e in c.events if e["event"] == "breakpoint"]
c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
c.close()
sys.stdout.reconfigure(encoding="utf-8")
print(json.dumps(res, ensure_ascii=False, indent=1))
