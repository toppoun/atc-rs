"""DBG0-W2: GDB DAP `variables` for locals in different construction states, with workarounds.

Usage: python -I -B w2_locals.py <poc_dir> [variant ...]
  <poc_dir> must contain w2_locals.cpp built as w2_locals.exe (prepare.py does this).
  variants: baseline, safe (w2_safe_printers.py), nostring (std::string printer disabled
  through the libstdc++ module), nolibstdcxx (whole libstdc++ printer disabled).
"""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
from poc_env import GDB  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
BREAKPOINTS = [13, 23, 25, 31]
PATTERNS = ["41", "ff", "00"]
DISABLE_STRING = (
    "python import libstdcxx.v6.printers as p; "
    "[setattr(p.libstdcxx_printer._lookup[k], 'enabled', False) "
    "for k in list(p.libstdcxx_printer._lookup) if k.endswith('basic_string')]"
)
VARIANTS = {
    "baseline": [],
    "safe": ["-x", os.path.join(HERE, "w2_safe_printers.py")],
    "nostring": ["-ex", DISABLE_STRING],
    "nolibstdcxx": ["-ex", "disable pretty-printer global libstdc++-v6"],
}


def scope_report(c, frame_id):
    scopes = c.request("scopes", {"frameId": frame_id})["body"]["scopes"]
    locals_ = [s for s in scopes if s.get("presentationHint") == "locals"]
    if not locals_:
        return {"scopes": [s["name"] for s in scopes]}
    scope = locals_[0]
    whole = c.request("variables", {"variablesReference": scope["variablesReference"]})
    report = {"whole": "ok" if whole["success"] else "FAIL: " + whole.get("message", "")}
    items = {}
    for i in range(scope.get("namedVariables", 0)):
        r = c.request("variables", {"variablesReference": scope["variablesReference"], "start": i, "count": 1})
        if not r["success"]:
            items["#%d" % i] = "FAIL: " + r.get("message", "")
            continue
        v = r["body"]["variables"][0]
        value = v["value"][:70]
        if v.get("variablesReference"):
            ch = c.request("variables", {"variablesReference": v["variablesReference"], "start": 0, "count": 4})
            if ch["success"]:
                value += " {" + ", ".join("%s=%s" % (x["name"], x["value"][:30]) for x in ch["body"]["variables"]) + "}"
            else:
                value += " {children FAIL: %s}" % ch.get("message", "")
        items[v["name"]] = value
    report["items"] = items
    return report


def run(poc, variant, pattern):
    c = DapClient([GDB, "-q", *VARIANTS[variant], "-i=dap"], cwd=poc,
                  log_path=os.path.join(poc, "dap-w2-locals-%s-%s.log" % (variant, pattern)))
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True,
                             "pathFormat": "path", "supportsVariablePaging": True, "supportsVariableType": True})
    seq = c.send("launch", {"program": os.path.join(poc, "w2_locals.exe"), "args": pattern, "cwd": poc})
    c.wait_event("initialized")
    c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "w2_locals.cpp")},
                                 "breakpoints": [{"line": line} for line in BREAKPOINTS]})
    c.request("configurationDone")
    c.wait_response(seq, 30)
    stops = []
    mark = 0
    for _ in range(len(BREAKPOINTS)):
        try:
            _, ev = c.wait_event("stopped", 20, after=mark)
        except TimeoutError:
            break
        tid = ev["body"]["threadId"]
        frames = c.request("stackTrace", {"threadId": tid, "levels": 3})["body"]["stackFrames"]
        stop = {"line": frames[0]["line"], "function": frames[0]["name"]}
        stop["frame0"] = scope_report(c, frames[0]["id"])
        if frames[0]["line"] == 13:
            stop["frame1"] = {"function": frames[1]["name"], **scope_report(c, frames[1]["id"])}
            stop["frame2"] = {"function": frames[2]["name"], **scope_report(c, frames[2]["id"])}
        if variant == "baseline" and frames[0]["line"] == 23 and pattern == "41":
            r = c.request("evaluate", {"expression": "info locals", "frameId": frames[0]["id"], "context": "repl"})
            stop["cli_info_locals"] = (r.get("body", {}).get("result") or r.get("message", ""))[:600]
        stops.append(stop)
        mark = len(c.events)
        c.request("continue", {"threadId": tid})
    try:
        c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    except TimeoutError:
        pass
    c.close()
    return {"variant": variant, "pattern": pattern, "stops": stops}


def main():
    poc = sys.argv[1]
    variants = sys.argv[2:] or list(VARIANTS)
    out = [run(poc, v, p) for v in variants for p in PATTERNS]
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
