"""DBG0-M (macOS): variable display, watch expressions and partial fetches with lldb-dap.

Usage: python3 -I -B m_locals.py <poc_dir> <scenario> [...]
Scenarios:
  states [program]  Locals at BP:entry/partial/ctor/all of m_locals.cpp with stack patterns 41, ff, 00
                    (program: m_locals (Apple Clang, libc++, default) or m_locals_gcc (g++, libstdc++))
  watch             evaluate a[i]-style expressions in the watch/hover/repl contexts, side effects
  partial           2*10^5-element vector: indexedVariables, start/count, full fetch cost, stale refs
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_dap import Session  # noqa: E402


def markers(path):
    found = {}
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            if "// BP:" in line:
                found[line.split("// BP:")[1].split()[0]] = n
    return found


def summary(v):
    out = {"name": v["name"], "type": v.get("type"), "value": v.get("value")}
    for k in ("indexedVariables", "namedVariables"):
        if v.get(k) is not None:
            out[k] = v[k]
    return out


def start(poc, program, args, lines, name):
    s = Session(poc, name)
    src = os.path.join(poc, "m_locals.cpp")
    cfg = {"program": os.path.join(poc, program), "args": args, "cwd": poc, "stopOnEntry": False}
    resp, bp = s.launch(cfg, lines, src)
    return s, resp, bp


def frame_locals(s, tid, frame_index=0):
    fr = s.frames(tid, frame_index + 1)[frame_index]
    sc = s.locals(fr["id"])[0]
    t = time.monotonic()
    res = s.vars(sc["variablesReference"])
    ms = round((time.monotonic() - t) * 1000, 1)
    return fr, res, ms


def states(poc, program="m_locals"):
    m = markers(os.path.join(poc, "m_locals.cpp"))
    order = ["entry", "partial", "ctor", "all"]
    result = {}
    for pattern in ("41", "ff", "00"):
        s, resp, bp = start(poc, program, [pattern], [m[k] for k in order], "states-%s-%s" % (program, pattern))
        per = {}
        try:
            after = 0
            for tag in order:
                i, st = s.stopped(after=after)
                after = i + 1
                tid = st["body"]["threadId"]
                frame_index = 1 if tag == "ctor" else 0  # the caller's frame holds the Node under construction
                fr, res, ms = frame_locals(s, tid, frame_index)
                entry = {"line": fr["line"], "frame": fr["name"], "success": res["success"], "ms": ms}
                if res["success"]:
                    vs = res["body"]["variables"]
                    entry["count"] = len(vs)
                    entry["variables"] = [summary(v) for v in vs]
                    # expand every container one level to see whether a child request fails
                    expand = {}
                    for v in vs:
                        if v.get("variablesReference"):
                            kw = {"start": 0, "count": 3} if v.get("indexedVariables") else {}
                            size = str(v.get("value", ""))
                            if not kw and size.startswith("size=") and int(size[5:]) > 1000:
                                # Without start/count lldb-dap builds every child: a garbage size keeps the
                                # adapter busy for minutes (see m_garbage.py), so do not ask.
                                expand[v["name"]] = "skipped: no indexedVariables and " + size
                                continue
                            c = s.vars(v["variablesReference"], **kw)
                            expand[v["name"]] = c["success"] and [summary(x) for x in c["body"]["variables"][:3]] or c.get("message")
                    entry["children"] = expand
                else:
                    entry["message"] = res.get("message")
                per[tag] = entry
                s.c.request("continue", {"threadId": tid})
            s.c.wait_event("exited", 15)
        finally:
            s.close()
        result[pattern] = per
    return result


def watch(poc):
    m = markers(os.path.join(poc, "m_locals.cpp"))
    s, resp, bp = start(poc, "m_locals", ["41"], [m["all"]], "watch")
    out = {}
    try:
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        fr = s.frames(tid, 1)[0]
        exprs = ["v[1]", "v[k]", "dp[1][2]", "dp[i][2]", "v.size()", "sum + v[1]", "sum + v[k]", "huge[199999]",
                 "fw.sum(7)", "s", "m", "pq", "q", "scoped"]
        for ctx in ("watch", "hover", "repl"):
            res = {}
            for e in exprs:
                n = s.n_events()
                t = time.monotonic()
                r = s.c.request("evaluate", {"expression": e, "frameId": fr["id"], "context": ctx}, timeout=30)
                ms = round((time.monotonic() - t) * 1000, 1)
                evs = [x["event"] for x in s.c.events[n:] if x["event"] != "output"]
                res[e] = {"success": r["success"], "result": (r.get("body") or {}).get("result", r.get("message")),
                          "type": (r.get("body") or {}).get("type"), "ms": ms, "events": evs}
            out[ctx] = res
        # side effect of a call made by an expression: fw.add(0, 100) changes fw.sum(7) and t[1]
        before = s.c.request("evaluate", {"expression": "fw.sum(7)", "frameId": fr["id"], "context": "watch"})["body"]["result"]
        call = s.c.request("evaluate", {"expression": "fw.add(0, 100)", "frameId": fr["id"], "context": "watch"})
        after = s.c.request("evaluate", {"expression": "fw.sum(7)", "frameId": fr["id"], "context": "watch"})["body"]["result"]
        out["side_effect"] = {"before": before, "call": call["success"], "after": after}
        s.c.request("continue", {"threadId": tid})
        _, ex = s.c.wait_event("exited", 15)
        out["exitCode_after_side_effect"] = ex["body"]["exitCode"]
    finally:
        s.close()
    return out


def partial(poc):
    m = markers(os.path.join(poc, "m_locals.cpp"))
    s, resp, bp = start(poc, "m_locals", ["41"], [m["all"]], "partial")
    out = {}
    try:
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        fr, res, ms = frame_locals(s, tid)
        out["locals_ms"] = ms
        huge = next(v for v in res["body"]["variables"] if v["name"] == "huge")
        out["huge"] = summary(huge)
        ref = huge["variablesReference"]
        t = time.monotonic()
        part = s.vars(ref, start=150000, count=3)
        out["start_150000_count_3"] = {"ms": round((time.monotonic() - t) * 1000, 1), "values": [(x["name"], x["value"]) for x in part["body"]["variables"]]}
        t = time.monotonic()
        first = s.vars(ref, start=0, count=100)
        out["first_100_ms"] = round((time.monotonic() - t) * 1000, 1)
        t = time.monotonic()
        allv = s.vars(ref, timeout=300)
        out["full_fetch"] = {"ms": round((time.monotonic() - t) * 1000, 1), "count": len(allv["body"]["variables"]),
                             "last": allv["body"]["variables"][-1]["value"] if allv["body"]["variables"] else None}
        dp = next(v for v in res["body"]["variables"] if v["name"] == "dp")
        rows = s.vars(dp["variablesReference"])["body"]["variables"]
        out["dp_row1"] = [x["value"] for x in s.vars(rows[1]["variablesReference"])["body"]["variables"]]
        # stale references: continue to the next stop, then ask again with the old numbers
        old = {"huge": ref, "dp": dp["variablesReference"], "row1": rows[1]["variablesReference"]}
        s.c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "m_locals.cpp")}, "breakpoints": [{"line": m["all"]}]})
        n = s.n_events()
        s.c.request("next", {"threadId": tid})
        s.stopped(after=n)
        out["old_refs_before_new_scopes"] = {k: (lambda r: (r["success"], len((r.get("body") or {}).get("variables", [])), r.get("message")))(s.vars(v)) for k, v in old.items()}
        fr2, res2, _ = frame_locals(s, tid)
        new_refs = {v["name"]: v["variablesReference"] for v in res2["body"]["variables"] if v.get("variablesReference")}
        out["new_refs"] = {k: new_refs.get(k) for k in ("huge", "dp", "v", "s")}
        stale = {}
        for k, v in old.items():
            r = s.vars(v, start=0, count=2)
            stale[k] = {"success": r["success"], "first": [(x["name"], x["value"]) for x in (r.get("body") or {}).get("variables", [])][:2], "message": r.get("message")}
        out["old_refs_after_new_scopes"] = stale
    finally:
        s.close()
    return out


SCENARIOS = {"states": states, "watch": watch, "partial": partial}

if __name__ == "__main__":
    poc = os.path.abspath(sys.argv[1])
    name = sys.argv[2]
    args = sys.argv[3:]
    print(json.dumps({name: SCENARIOS[name](poc, *args)}, ensure_ascii=False, indent=1))
