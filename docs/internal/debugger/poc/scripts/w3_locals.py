"""DBG0-W3 (Windows): variable display of MSYS2 g++ (libstdc++) programs with lldb-dap.

Usage: python -I -B w3_locals.py <poc_dir> <22|23> <scenario> [...]
Scenarios:
  states             m_locals.cpp at BP:entry/partial/ctor/all with stack patterns 41, ff, 00
  garbage=<var>[,s[,raw[,tag]]]
                     children of a not-yet-constructed container (BP:entry, or BP:<tag>), asked the way VS
                     Code does (indexed children 100 at a time) or, with raw, without any count (a number
                     instead of raw asks for 100 children from that index); up to s seconds (default 60),
                     then cancel, disconnect and a forced end
  formatters         which libstdc++ synthetic providers are registered, and whether they are scripts
  watch              watch/hover expressions and the side effect of a call
  flags              w3_acl.cpp (bits/stdc++.h, ACL) built with the atc-rs default flags plus debug flags
  gdb[=<script>]     the same program, expressions and fetches with gdb -i=dap and w3_safe_printers.py
                     (or the named printer script in this directory)
  summaries          one-line summaries for pair, queue and priority_queue through initCommands (no Python)
  partial            2*10^5 elements: start/count against a full fetch (time and memory limits), old references
"""
import ctypes
import ctypes.wintypes as wt
import os
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
import w3_env as env  # noqa: E402
from w3_dap import Session, console, exe, exit_code, run  # noqa: E402

ORDER = ["entry", "partial", "ctor", "all"]
FULL_FETCH_SECONDS = 60
FULL_FETCH_MIB = 2048


class COUNTERS(ctypes.Structure):
    _fields_ = [("cb", wt.DWORD), ("faults", wt.DWORD)] + [(n, ctypes.c_size_t) for n in (
        "peak_ws", "ws", "qpp", "qp", "qpnp", "qnp", "pagefile", "peak_pagefile")]


def memory_mib(handle):
    c = COUNTERS()
    c.cb = ctypes.sizeof(c)
    k = ctypes.WinDLL("kernel32")
    k.K32GetProcessMemoryInfo.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD]
    k.K32GetProcessMemoryInfo(handle, ctypes.byref(c), c.cb)
    return round(c.ws / 2**20, 1)


def cpu_seconds(handle):
    t = [wt.FILETIME() for _ in range(4)]
    k = ctypes.WinDLL("kernel32")
    k.GetProcessTimes.argtypes = [wt.HANDLE] + [ctypes.c_void_p] * 4
    k.GetProcessTimes(handle, *[ctypes.byref(x) for x in t])
    return sum((x.dwHighDateTime << 32 | x.dwLowDateTime) / 1e7 for x in t[2:])


def start(poc, version, name, bps, args=("41",), program="m_locals", **cfg):
    src = os.path.join(poc, "m_locals.cpp")
    m = env.markers(src)
    s = Session(poc, version, name)
    s.launch({"program": exe(poc, program), "args": list(args), "cwd": poc, **cfg}, [m[b] for b in bps], src)
    return s


def brief(v):
    out = [v.get("type", ""), v["value"][:60]]
    return out + ["indexed=%s" % v["indexedVariables"]] if v.get("indexedVariables") is not None else out


def states(poc, version, program="m_locals"):
    """Locals in four construction states. The first level of every child list is bounded by count."""
    result = {}
    for pattern in ("41", "ff", "00"):
        s = start(poc, version, "states-%s-%s" % (program, pattern), ORDER, [pattern], program)
        per, after = {}, 0
        try:
            for tag in ORDER:
                after, st = s.stopped(after=after)
                after += 1
                tid = st["body"]["threadId"]
                fr = s.frames(tid, 4)
                f = next(x for x in fr if x["name"].startswith("body"))
                t = time.monotonic()
                res = s.vars(s.locals_ref(f["id"]))
                entry = {"line": fr[0]["line"], "ok": res["success"], "ms": round((time.monotonic() - t) * 1000)}
                if not res["success"]:
                    entry["message"] = res.get("message")
                    per[tag] = entry
                    break
                entry["vars"] = {}
                for v in res["body"]["variables"]:
                    row = brief(v)
                    if v.get("variablesReference"):
                        t = time.monotonic()
                        try:
                            c = s.vars(v["variablesReference"], start=0, count=4, timeout=15)
                        except TimeoutError:
                            row.append("CHILDREN TIMEOUT 15 s")
                            entry["vars"][v["name"]] = row
                            per[tag] = entry
                            raise
                        ms = round((time.monotonic() - t) * 1000)
                        kids = c["body"]["variables"] if c["success"] else c.get("message")
                        row.append([(x["name"], x["value"][:40]) for x in kids[:4]] if c["success"] else kids)
                        if c["success"] and len(kids) > 4:
                            row.append("count ignored: %d children" % len(kids))
                        if ms > 500:
                            row.append("%d ms" % ms)
                    entry["vars"][v["name"]] = row
                per[tag] = entry
                s.go("continue", tid)
            per["exitCode"] = exit_code(s, 15)
        except TimeoutError as e:
            per["stopped_by"] = repr(e)
            s.close(kill=True)
        finally:
            if s.c.p.poll() is None:
                s.close()
        result[pattern] = per
    return result


def garbage(poc, version, spec="um,60"):
    """Expand a not-yet-constructed container the way VS Code does, then try to get out."""
    var, seconds, raw, tag = (spec.split(",") + ["", "", ""])[:4]
    seconds = float(seconds or 60)
    s = start(poc, version, "garbage-%s%s-%s" % (var, raw, tag or "entry"), [tag or "entry"])
    out = {"variable": var}
    try:
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        f = s.frames(tid, 1)[0]
        v = next(x for x in s.vars(s.locals_ref(f["id"]))["body"]["variables"] if x["name"] == var)
        out["listed"] = brief(v)
        handle = int(s.c.p._handle)
        args = {"variablesReference": v["variablesReference"]}
        if v.get("indexedVariables") and raw != "raw":  # VS Code pages indexed children, 100 at a time
            args.update(filter="indexed", start=int(raw or 0), count=100)
        out["request"] = {k: x for k, x in args.items() if k != "variablesReference"}
        seq, t0, samples = s.c.send("variables", args), time.monotonic(), []
        while time.monotonic() - t0 < seconds and seq not in s.c.responses and not s.c.closed:
            time.sleep(min(1, seconds / 10))
            samples.append((round(time.monotonic() - t0, 1), memory_mib(handle), round(cpu_seconds(handle), 1)))
            if samples[-1][1] > FULL_FETCH_MIB:
                out["memory_limit"] = samples[-1]
                break
        r = s.c.responses.get(seq)
        out["answered"] = None if r is None else {"success": r["success"], "seconds": round(time.monotonic() - t0, 2),
                                                  "children": len((r.get("body") or {}).get("variables", [])), "message": r.get("message"),
                                                  "head": [(x["name"], x["value"][:40]) for x in (r.get("body") or {}).get("variables", [])[:3]]}
        out["samples(s, MiB, cpu s)"] = samples[-3:]
        out["adapter_closed"] = s.c.closed
        probe = s.c.send("threads")
        time.sleep(2)
        out["threads_answered_in_2s"] = probe in s.c.responses
        if r is None and not s.c.closed:
            t = time.monotonic()
            c = s.c.send("cancel", {"requestId": seq})
            for _ in range(50):
                if seq in s.c.responses:
                    break
                time.sleep(0.1)
            out["cancel"] = {"cancel_answered": c in s.c.responses, "request_ended": seq in s.c.responses,
                             "seconds": round(time.monotonic() - t, 1), "message": (s.c.responses.get(seq) or {}).get("message")}
        if seq not in s.c.responses and not s.c.closed:
            d = s.c.send("disconnect", {"terminateDebuggee": True})
            t = time.monotonic()
            for _ in range(100):
                if d in s.c.responses or s.c.closed:
                    break
                time.sleep(0.1)
            out["disconnect"] = {"answered": d in s.c.responses, "adapter_closed": s.c.closed, "seconds": round(time.monotonic() - t, 1)}
    finally:
        if s.c.p.poll() is None:
            t = time.monotonic()
            kids = env.descendants(s.c.p.pid)
            s.c.p.kill()  # the way out that does not depend on DAP
            s.c.p.wait()
            while any(k.alive() for k in kids) and time.monotonic() - t < 5:
                time.sleep(0.02)
            out["forced_end"] = {"seconds": round(time.monotonic() - t, 2), "left": [k.name for k in kids if k.alive()]}
    return out


def formatters(poc, version):
    s = start(poc, version, "formatters", ["all"])
    out = {}
    try:
        _, st = s.stopped()
        f = s.frames(st["body"]["threadId"], 1)[0]
        for name, cmd in {"synthetic": "`type synthetic list -l c++", "um": "`frame variable um", "raw_vector": "`frame variable -R v",
                          "version": "`version -v"}.items():
            r = s.evaluate(cmd, f["id"], "repl")
            text = (r.get("body") or {}).get("result") or r.get("message") or ""
            if name == "synthetic":
                text = [x.strip() for x in text.splitlines() if "std::" in x and "__1" not in x and "__cxx11" not in x][:40] or text[:600]
            out[name] = text if isinstance(text, list) else text[:900]
    finally:
        s.close()
    return out


def answer(r):
    body = r.get("body") or {}
    return body.get("result") or (body.get("error") or {}).get("format") or r.get("message") or ""


def watch(poc, version):
    s = start(poc, version, "watch", ["all"])
    out = {}
    try:
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        f = s.frames(tid, 1)[0]
        exprs = ["v[1]", "dp[1][2]", "dp[i][2]", "v.size()", "sum + v[1]", "huge[199999]", "s", "s.size()", "m[1]", "m.size()", "um.size()",
                 "pq.top()", "fw.sum(7)", "node.name", "scoped"]
        for ctx in ("watch", "hover"):
            out[ctx] = {}
            for e in exprs:
                n, t = s.mark(), time.monotonic()
                r = s.evaluate(e, f["id"], ctx)
                out[ctx][e] = [answer(r)[:150], "%d ms" % ((time.monotonic() - t) * 1000),
                               [x["event"] for x in s.c.events[n:] if x["event"] not in ("output", "module")]]
        # `m[1]` is a variable path (the second child), not a call of operator[]: compare with the key lookup.
        r = s.evaluate("m[1]", f["id"])["body"]
        out["m[1] children"] = [(x["name"], x["value"]) for x in s.vars(r["variablesReference"])["body"]["variables"]] if r.get("variablesReference") else None
        for e in ("m.at(1)", "m.find(1)->second", "(m)[1]", "um[\"u1\"]", "um.at(\"u1\")", "st.count(\"a\")", "dq[1]", "q.front()"):
            out[e] = answer(s.evaluate(e, f["id"]))[:200]
        value = lambda e: s.evaluate(e, f["id"])["body"].get("result")  # noqa: E731
        out["side_effect"] = [value("fw.sum(7)"), s.evaluate("fw.add(0, 100)", f["id"])["success"], value("fw.sum(7)")]
        s.go("continue", tid)
        out["exitCode"] = exit_code(s)
    finally:
        s.close()
    return out


DEFAULT_FLAGS = ["-std=c++23", "-O2", "-Wall", "-Wextra"]  # RunnerConfig's defaults
FLAG_SETS = {
    "default + -g -O0": ["-g", "-O0"],
    "default + -g -O0 -gdwarf-4": ["-g", "-O0", "-gdwarf-4"],
    "default + -g -Og": ["-g", "-Og"],
    "default + -g": ["-g"],
    "default + -g -O0 -static": ["-g", "-O0", "-static"],
    "default + -g -O0 + debug.hpp": ["-g", "-O0", "-DLOCAL", "-D_GLIBCXX_ASSERTIONS", "-I", os.path.join(env.REPO, "assets")],
    "default + -g -O0 -D_GLIBCXX_DEBUG": ["-g", "-O0", "-D_GLIBCXX_DEBUG"],
}


def flags(poc, version):
    src = os.path.join(poc, "w3_acl.cpp")
    line = env.markers(src)["acl"]
    out = {}
    for label, extra in FLAG_SETS.items():
        t = time.monotonic()
        r = env.build("w3_acl.cpp", "w3_acl.exe", poc, [*DEFAULT_FLAGS, *extra])
        row = {"build_s": round(time.monotonic() - t, 1)}
        out[label] = row
        if r.returncode:
            row["error"] = r.stderr[-400:]
            continue
        row["exe_mib"] = round(os.path.getsize(os.path.join(poc, "w3_acl.exe")) / 2**20, 1)
        s = Session(poc, version, "flags")
        try:
            _, bp = s.launch({"program": exe(poc, "w3_acl"), "cwd": poc}, [line], src)
            row["verified"] = bp["body"]["breakpoints"][0]["verified"]
            _, st = s.stopped()
            f = s.frames(st["body"]["threadId"], 1)[0]
            row["frame"] = [f["name"], f["line"]]
            t = time.monotonic()
            vs = s.vars(s.locals_ref(f["id"]))["body"]["variables"]
            row["locals_ms"] = round((time.monotonic() - t) * 1000)
            row["vars"] = {}
            for v in vs:
                item = [v["value"][:70]]
                if v.get("variablesReference"):
                    item.append([(x["name"], x["value"][:40]) for x in s.vars(v["variablesReference"], start=0, count=3)["body"]["variables"][:3]])
                row["vars"][v["name"]] = item
        except TimeoutError as e:
            row["error"] = repr(e)
        finally:
            s.close()
    return out


SUMMARIES = [
    'type summary add -x "^std::pair<.+>$" --summary-string "(${var.first}, ${var.second})"',
    'type summary add -x "^std::(priority_)?queue<.+>$" --summary-string "${var.c}"',
    'type summary add -x "^std::stack<.+>$" --summary-string "${var.c}"',
]


def summaries(poc, version):
    s = start(poc, version, "summaries", ["all"], initCommands=SUMMARIES)
    out = {}
    try:
        _, st = s.stopped()
        f = s.frames(st["body"]["threadId"], 1)[0]
        for v in s.vars(s.locals_ref(f["id"]))["body"]["variables"]:
            if v["name"] in ("p", "m", "um", "q", "pq", "node"):
                out[v["name"]] = [v["value"], [(x["name"], x["value"]) for x in s.vars(v["variablesReference"], start=0, count=4)["body"]["variables"]]]
        out["watch m[1]"] = answer(s.evaluate("m[1]", f["id"]))
    finally:
        s.close()
    return out


def gdb(poc, version, script="w3_safe_printers.py"):
    """Reference values from the existing GDB setup (the version argument is not used)."""
    src = os.path.join(poc, "m_locals.cpp")
    c = DapClient([env.GDB, "-q", "-x", os.path.join(env.HERE, script), "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-w3-gdb-locals.log"))
    out = {}
    try:
        c.request("initialize", {"clientID": "atc-w3", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path", "supportsVariablePaging": True, "supportsVariableType": True})
        seq = c.send("launch", {"program": exe(poc, "m_locals"), "cwd": poc})
        c.wait_event("initialized")
        c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": [{"line": env.markers(src)["all"]}]})
        c.request("configurationDone")
        c.wait_response(seq, 30)
        tid = c.wait_event("stopped")[1]["body"]["threadId"]
        f = c.request("stackTrace", {"threadId": tid, "levels": 1})["body"]["stackFrames"][0]
        ref = c.request("scopes", {"frameId": f["id"]})["body"]["scopes"][0]["variablesReference"]
        t = time.monotonic()
        loc = c.request("variables", {"variablesReference": ref}, timeout=60)["body"]["variables"]
        out["locals_ms"] = round((time.monotonic() - t) * 1000)
        out["vars"] = {}
        for v in loc:
            row = [v["value"][:60]]
            if v.get("variablesReference"):
                r = c.request("variables", {"variablesReference": v["variablesReference"], "start": 0, "count": 4})
                row.append([(x["name"], x["value"][:40]) for x in r["body"]["variables"]] if r["success"] else r.get("message"))
            out["vars"][v["name"]] = row
        for e in ("v[1]", "dp[1][2]", "v.size()", "m[1]", "m.at(1)", "pq.top()", "q.front()", "dq[1]", "fw.sum(7)", "s"):
            r = c.request("evaluate", {"expression": e, "frameId": f["id"], "context": "watch"})
            out["watch " + e] = ((r.get("body") or {}).get("result") or r.get("message") or "")[:120]
        huge = next(v for v in loc if v["name"] == "huge")["variablesReference"]
        for label, kw in {"150000+3": {"start": 150000, "count": 3}, "0+100": {"start": 0, "count": 100}, "full": {}}.items():
            t = time.monotonic()
            try:
                n = len(c.request("variables", {"variablesReference": huge, **kw}, timeout=FULL_FETCH_SECONDS)["body"]["variables"])
            except TimeoutError:
                n = "over %d s" % FULL_FETCH_SECONDS
            out["huge " + label] = [round((time.monotonic() - t) * 1000, 1), n, memory_mib(int(c.p._handle))]
    finally:
        c.p.kill()
        c.close()
    return out


def partial(poc, version):
    s = start(poc, version, "partial", ["all"])
    out = {}
    try:
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        out["stopped"] = {k: st["body"].get(k) for k in ("reason", "threadId", "hitBreakpointIds")}
        f = s.frames(tid, 1)[0]
        t = time.monotonic()
        loc = {v["name"]: v for v in s.vars(s.locals_ref(f["id"]))["body"]["variables"]}
        out["locals_ms"] = round((time.monotonic() - t) * 1000)
        ref = loc["huge"]["variablesReference"]
        out["huge"] = brief(loc["huge"])
        for label, kw in {"150000+3": {"start": 150000, "count": 3}, "0+100": {"start": 0, "count": 100}, "150000+3 again": {"start": 150000, "count": 3}}.items():
            t = time.monotonic()
            r = s.vars(ref, **kw)["body"]["variables"]
            out[label] = {"ms": round((time.monotonic() - t) * 1000, 1), "n": len(r), "first": (r[0]["name"], r[0]["value"]) if r else None}
        handle, peak, stop = int(s.c.p._handle), [0], threading.Event()

        def guard():
            while not stop.wait(0.2):
                peak[0] = max(peak[0], memory_mib(handle))
                if peak[0] > FULL_FETCH_MIB:
                    s.c.p.kill()
                    return

        before = memory_mib(handle)
        threading.Thread(target=guard, daemon=True).start()
        t = time.monotonic()
        try:
            r = s.vars(ref, timeout=FULL_FETCH_SECONDS)["body"]["variables"]
            out["full"] = {"s": round(time.monotonic() - t, 2), "n": len(r), "last": r[-1]["value"] if r else None}
        except TimeoutError:
            out["full"] = "over %d s or %d MiB" % (FULL_FETCH_SECONDS, FULL_FETCH_MIB)
        stop.set()
        out["adapter_mib_before_peak"] = [before, peak[0]]
        old = {k: loc[k]["variablesReference"] for k in ("huge", "dp", "m")}
        n = s.go("next", tid)
        s.stopped(after=n)
        show = lambda r: [r["success"], len((r.get("body") or {}).get("variables", [])), r.get("message")]  # noqa: E731
        out["old_refs_after_step"] = {k: show(s.vars(v, start=0, count=2)) for k, v in old.items()}
        f = s.frames(tid, 1)[0]
        new = {v["name"]: v["variablesReference"] for v in s.vars(s.locals_ref(f["id"]))["body"]["variables"]}
        out["refs_old_new"] = {k: [old[k], new.get(k)] for k in old}
        out["old_refs_after_new_scopes"] = {k: show(s.vars(v, start=0, count=2)) for k, v in old.items()}
    finally:
        s.close()
        out["console"] = console(s.c, 200)
    return out


SCENARIOS = {"states": states, "garbage": garbage, "formatters": formatters, "watch": watch, "flags": flags, "gdb": gdb, "summaries": summaries, "partial": partial}

if __name__ == "__main__":
    run(SCENARIOS, sys.argv[1:])
