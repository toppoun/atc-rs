"""DBG0-M (macOS): lldb-dap scenarios driven by the shared minimal DAP client.

Usage: python3 -I -B m_dap.py <poc_dir> <scenario> [...]
<poc_dir> is the directory made by m_prepare.py (outside the repository).
Each scenario prints one JSON object and writes the DAP traffic to <poc_dir>/dap-m-<scenario>.log.
Scenarios: caps variants basic restart restart_lc restart_gen restart_refuse
(stdio, FIFO and output limits: m_stdio.py; variables: m_locals.py; reaping: m_reap.py)
"""
import hashlib
import json
import os
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
from m_env import LLDB_DAP  # noqa: E402
from m_fifo import FifoReader, make_session_dir, make_fifo  # noqa: E402

BP_LINE = 24  # m_poc.cpp: sum = add(sum, a[i]);


class Session:
    def __init__(self, poc, name, adapter=None):
        self.poc = poc
        self.c = DapClient([adapter or LLDB_DAP], cwd=poc, log_path=os.path.join(poc, "dap-m-%s.log" % name))
        self.init = self.c.request("initialize", {
            "clientID": "atc-dbgm", "adapterID": "lldb-dap", "pathFormat": "path",
            "linesStartAt1": True, "columnsStartAt1": True, "supportsVariableType": True,
            "supportsRunInTerminalRequest": False, "supportsStartDebuggingRequest": False,
        })

    def launch(self, cfg, bps=None, source=None):
        seq = self.c.send("launch", cfg)
        self.c.wait_event("initialized", 20)
        bp = None
        if bps:
            bp = self.c.request("setBreakpoints", {"source": {"path": source}, "breakpoints": [{"line": l} for l in bps]})
        self.c.request("configurationDone")
        resp = self.c.wait_response(seq, 30)
        return resp, bp

    def stopped(self, after=0, timeout=20):
        return self.c.wait_event("stopped", timeout, after=after)

    def frames(self, tid, levels=5):
        return self.c.request("stackTrace", {"threadId": tid, "startFrame": 0, "levels": levels})["body"]["stackFrames"]

    def locals(self, frame_id):
        scopes = self.c.request("scopes", {"frameId": frame_id})["body"]["scopes"]
        return scopes

    def vars(self, ref, timeout=20, **kw):
        args = {"variablesReference": ref}
        args.update(kw)
        return self.c.request("variables", args, timeout=timeout)

    def n_events(self):
        return len(self.c.events)

    def close(self):
        try:
            self.c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
        except Exception:
            pass
        return self.c.close()


def exe(poc, name="m_poc"):
    return os.path.join(poc, name)


def base_cfg(poc, program="m_poc", **extra):
    cfg = {"program": exe(poc, program), "cwd": poc, "stopOnEntry": False}
    cfg.update(extra)
    return cfg


def lldb_quote(path):
    """Quote a path for an LLDB command argument (double quotes, backslash escapes)."""
    return '"' + path.replace("\\", "\\\\").replace('"', '\\"') + '"'


def redirect(mode, inp, out, err):
    """Launch-configuration fragment that connects the debuggee's stdio to the given paths."""
    if mode == "stdio":  # documented for lldb-dap 22.0 and later
        return {"stdio": [inp, out, err]}
    if mode == "settings":  # LLDB target settings, read by the normal launch
        return {"preRunCommands": ["settings set target.%s-path %s" % (k, lldb_quote(v)) for k, v in (("input", inp), ("output", out), ("error", err))]}
    if mode == "launchCommands":
        return {"launchCommands": ["process launch -s -i %s -o %s -e %s" % (lldb_quote(inp), lldb_quote(out), lldb_quote(err))]}
    raise ValueError(mode)


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except OSError as e:
        return "<%s>" % e.strerror


def summarize_outputs(c):
    cats = {}
    for o in c.outputs():
        cats.setdefault(o.get("category", "?"), []).append(o.get("output", ""))
    return {k: "".join(v)[-400:] for k, v in cats.items()}


def run_to_end(s, timeout=20):
    _, ev = s.c.wait_event("exited", timeout)
    return ev["body"]["exitCode"]


# ---------------------------------------------------------------- scenarios

def caps(poc):
    s = Session(poc, "caps")
    body = s.init.get("body", {})
    s.c.close()
    return {"capabilities": body}


def variants(poc):
    """Which documented launch options actually redirect stdin/stdout/stderr."""
    out = {}
    inp = os.path.join(poc, "in.txt")
    cases = {
        "stdio": lambda o, e: {"stdio": [inp, o, e]},
        "launchCommands": lambda o, e: {"launchCommands": ['process launch -i "%s" -o "%s" -e "%s"' % (inp, o, e)]},
        "settings_preRun": lambda o, e: {"preRunCommands": [
            'settings set target.input-path "%s"' % inp, 'settings set target.output-path "%s"' % o,
            'settings set target.error-path "%s"' % e]},
        "default": lambda o, e: {},
        "console_internal": lambda o, e: {"console": "internalConsole"},
    }
    for name, mk in cases.items():
        o = os.path.join(poc, "v-%s.out" % name)
        e = os.path.join(poc, "v-%s.err" % name)
        for p in (o, e):
            if os.path.exists(p):
                os.unlink(p)
        s = Session(poc, "variants-" + name)
        try:
            resp, _ = s.launch(base_cfg(poc, **mk(o, e)))
            try:
                code = run_to_end(s, 15)
            except TimeoutError:
                code = "timeout"
            out[name] = {
                "launch": {"success": resp.get("success"), "message": resp.get("message")},
                "exitCode": code,
                "stdout_file": read(o).decode() if isinstance(read(o), bytes) else read(o),
                "stderr_file": read(e).decode() if isinstance(read(e), bytes) else read(e),
                "output_events": summarize_outputs(s.c),
                "reverse_requests": [r["command"] for r in s.c.reverse_requests],
            }
        finally:
            s.close()
    return out


def basic(poc, mode="settings"):
    """Breakpoint, stack, locals, vector children, steps, outputs while stopped, terminate."""
    sd = make_session_dir(os.path.join(poc, "sess-basic"))
    fo, fe = make_fifo(sd, "out"), make_fifo(sd, "err")
    ro, re_ = FifoReader(fo, "stdout"), FifoReader(fe, "stderr")
    inp = os.path.join(poc, "in.txt")
    s = Session(poc, "basic")
    r = {"capabilities_restart": s.init["body"].get("supportsRestartRequest")}
    try:
        resp, bp = s.launch(base_cfg(poc, **redirect(mode, inp, fo, fe)), [BP_LINE], os.path.join(poc, "m_poc.cpp"))
        r["launch"] = resp.get("success")
        r["breakpoint"] = bp["body"]["breakpoints"]
        _, pe = s.c.wait_event("process", 10)
        r["process"] = pe["body"]
        i, st = s.stopped()
        tid = st["body"]["threadId"]
        r["stopped"] = st["body"]
        fr = s.frames(tid)
        r["top_frame"] = {k: fr[0].get(k) for k in ("name", "line")}
        r["top_frame"]["source"] = fr[0]["source"]["path"]
        scopes = s.locals(fr[0]["id"])
        r["scopes"] = [{k: sc.get(k) for k in ("name", "variablesReference", "namedVariables", "indexedVariables", "expensive")} for sc in scopes]
        lv = s.vars(scopes[0]["variablesReference"])
        r["locals_success"] = lv["success"]
        r["locals"] = [{k: v.get(k) for k in ("name", "type", "value", "variablesReference", "indexedVariables", "namedVariables")} for v in lv["body"]["variables"]]
        a = next(v for v in lv["body"]["variables"] if v["name"] == "a")
        r["a_partial"] = s.vars(a["variablesReference"], start=1, count=2)["body"]["variables"]
        dp = next(v for v in lv["body"]["variables"] if v["name"] == "dp")
        rows = s.vars(dp["variablesReference"])["body"]["variables"]
        r["dp_rows"] = len(rows)
        r["dp_row1"] = [v["value"] for v in s.vars(rows[1]["variablesReference"])["body"]["variables"]]
        # continue to second stop: first iteration's lines must be readable while stopped
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        _, st2 = s.stopped(after=n)
        time.sleep(0.3)
        r["stdout_while_stopped"] = ro.snapshot()
        r["stderr_while_stopped"] = re_.snapshot()
        old = s.vars(a["variablesReference"])
        r["old_reference_after_continue"] = {"success": old["success"], "message": old.get("message"), "n": len(old.get("body", {}).get("variables", []))}
        # step into add(), over inside it, out back to main, over to the next line
        steps = []
        for cmd in ("stepIn", "next", "stepOut", "next", "stepIn"):
            n = s.n_events()
            s.c.request(cmd, {"threadId": tid})
            _, ev = s.stopped(after=n)
            f = s.frames(tid, 1)[0]
            steps.append({"cmd": cmd, "reason": ev["body"]["reason"], "frame": f["name"], "line": f["line"]})
        r["steps"] = steps
        s.c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "m_poc.cpp")}, "breakpoints": []})
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        _, ex = s.c.wait_event("exited", 15, after=n)
        r["exitCode"] = ex["body"]["exitCode"]
        s.c.wait_event("terminated", 10)
        time.sleep(0.3)
    finally:
        s.close()
        r["stdout"] = ro.finish()
        r["stderr"] = re_.finish()
        r["output_events"] = summarize_outputs(s.c)
    return r


def restart(poc):
    """lldb-dap's own `restart`: events, re-run hooks, FIFO reconnection, input re-read, new arguments."""
    sd = make_session_dir(os.path.join(poc, "sess-restart"))
    fifos = {g: (make_fifo(sd, "out-%d" % g), make_fifo(sd, "err-%d" % g)) for g in (1, 2)}
    readers = {g: (FifoReader(o, "out%d" % g), FifoReader(e, "err%d" % g)) for g, (o, e) in fifos.items()}
    inp = os.path.join(poc, "in.txt")
    src = os.path.join(poc, "m_poc.cpp")

    def cfg(g):
        c = base_cfg(poc, **redirect("settings", inp, *fifos[g]))
        c["initCommands"] = ['script print("INIT-HOOK")']
        c["preRunCommands"] = ['script print("PRERUN-HOOK gen%d")' % g] + c["preRunCommands"]
        return c

    s = Session(poc, "restart")
    r = {"supportsRestartRequest": s.init["body"].get("supportsRestartRequest")}
    timeline = []

    def mark(what):
        timeline.append((round(time.monotonic() - t0, 3), what))

    t0 = time.monotonic()
    try:
        s.launch(cfg(1), [BP_LINE], src)
        _, pe = s.c.wait_event("process", 10)
        r["pid_gen1"] = pe["body"]["systemProcessId"]
        i, st = s.stopped()
        tid = st["body"]["threadId"]
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        i, st = s.stopped(after=n)
        time.sleep(0.2)
        r["gen1_stdout_before_restart"] = readers[1][0].snapshot()
        # 1) restart with the same arguments (what VS Code sends for an inline configuration)
        n = s.n_events()
        mark("restart-1 sent")
        resp = s.c.request("restart", {"arguments": cfg(1)}, timeout=30)
        mark("restart-1 response %s" % resp.get("success"))
        i, st = s.stopped(after=n, timeout=20)
        mark("stopped after restart-1")
        evs = [(e["event"], (e.get("body") or {}).get("reason") or (e.get("body") or {}).get("exitCode") or (e.get("body") or {}).get("systemProcessId") or ((e.get("body") or {}).get("output") or "")[:60].strip())
               for e in s.c.events[n:] if e["event"] != "module"]
        r["events_restart_1"] = evs
        tid = st["body"]["threadId"]
        fr = s.frames(tid, 1)[0]
        lv = s.vars(s.locals(fr["id"])[0]["variablesReference"])["body"]["variables"]
        r["after_restart_1_locals"] = {v["name"]: v["value"] for v in lv if v["name"] in ("n", "sum", "i")}
        r["pid_after_restart_1"] = s.c.request("evaluate", {"expression": "(int)getpid()", "frameId": fr["id"], "context": "repl"})["body"]["result"]
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        s.stopped(after=n)
        time.sleep(0.2)
        r["gen1_fifo_after_restart_1"] = readers[1][0].snapshot()
        r["gen1_fifo_events_after_restart_1"] = list(readers[1][0].events)
        # 2) restart with different arguments (the generation-2 FIFOs)
        n = s.n_events()
        mark("restart-2 sent")
        resp = s.c.request("restart", {"arguments": cfg(2)}, timeout=30)
        mark("restart-2 response %s" % resp.get("success"))
        i, st = s.stopped(after=n, timeout=20)
        r["events_restart_2"] = [(e["event"], ((e.get("body") or {}).get("output") or "")[:60].strip()) for e in s.c.events[n:] if e["event"] != "module"]
        tid = st["body"]["threadId"]
        s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        _, ex = s.c.wait_event("exited", 15, after=n)
        r["exitCode"] = ex["body"]["exitCode"]
        time.sleep(0.3)
    finally:
        s.close()
        r["timeline"] = timeline
        for g, (ro, re_) in readers.items():
            r["gen%d" % g] = {"stdout": ro.finish(), "stderr": re_.finish()}
        r["console"] = summarize_outputs(s.c).get("console")
    return r


def restart_lc(poc):
    """Launch through launchCommands, then ask lldb-dap to restart (is restart refused?)."""
    sd = make_session_dir(os.path.join(poc, "sess-restart-lc"))
    fo, fe = make_fifo(sd, "out"), make_fifo(sd, "err")
    ro, re_ = FifoReader(fo, "out"), FifoReader(fe, "err")
    inp = os.path.join(poc, "in.txt")
    src = os.path.join(poc, "m_poc.cpp")
    cfg = base_cfg(poc, **redirect("launchCommands", inp, fo, fe))
    s = Session(poc, "restart-lc")
    r = {}
    try:
        resp, bp = s.launch(cfg, [BP_LINE], src)
        r["launch"] = {"success": resp.get("success"), "message": resp.get("message")}
        r["breakpoint_verified"] = bp["body"]["breakpoints"][0].get("verified")
        try:
            _, pe = s.c.wait_event("process", 5)
            r["process_event"] = pe["body"]
        except TimeoutError:
            r["process_event"] = None
        i, st = s.stopped()
        r["first_stop"] = st["body"].get("reason")
        tid = st["body"]["threadId"]
        if st["body"].get("reason") != "breakpoint":
            n = s.n_events()
            s.c.request("continue", {"threadId": tid})
            i, st = s.stopped(after=n)
            r["second_stop"] = st["body"].get("reason")
        fr = s.frames(tid, 1)[0]
        r["frame"] = (fr["name"], fr["line"])
        n = s.n_events()
        resp = s.c.request("restart", {"arguments": cfg}, timeout=30)
        r["restart_response"] = {"success": resp.get("success"), "message": resp.get("message")}
        time.sleep(1.0)
        r["events_after_restart"] = [(e["event"], ((e.get("body") or {}).get("output") or (e.get("body") or {}).get("reason") or "")[:70].strip())
                                     for e in s.c.events[n:] if e["event"] != "module"]
        th = s.c.request("threads")
        r["threads_after_restart"] = th["success"]
        fr = s.frames(tid, 1)[0]
        r["frame_after_restart"] = (fr["name"], fr["line"])
        s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        _, ex = s.c.wait_event("exited", 15, after=n)
        r["exitCode"] = ex["body"]["exitCode"]
        time.sleep(0.3)
    finally:
        s.close()
        r["stdout"] = ro.finish()
        r["stderr"] = re_.finish()
    return r


GEN_SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "m_lldb_gen.py")


def gen_cfg(poc, sdir, program="m_poc"):
    """Launch through the in-LLDB generation handshake (m_lldb_gen.py); see m_owner.py."""
    return {"program": exe(poc, program), "cwd": poc,
            "launchCommands": ["command script import %s" % lldb_quote(GEN_SCRIPT), "atc-gen-launch %s" % sdir]}


def restart_gen(poc, allow="allow"):
    """Restart with the per-launch handshake: each generation gets its own FIFO pair, armed first."""
    from m_owner import Owner
    sdir = os.path.join(poc, "sess-gen-%s" % allow)
    owner = Owner(sdir, os.path.join(poc, "in.txt"), cwd=poc, allow_restart=(allow == "allow"))
    src = os.path.join(poc, "m_poc.cpp")
    cfg = gen_cfg(poc, sdir)
    s = Session(poc, "restart-gen-%s" % allow)
    r = {}
    try:
        resp, bp = s.launch(cfg, [BP_LINE], src)
        r["launch"] = {"success": resp.get("success"), "message": resp.get("message")}
        i, st = s.stopped()
        tid = st["body"]["threadId"]
        r["first_stop"] = (st["body"].get("reason"), s.frames(tid, 1)[0]["line"])
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        s.stopped(after=n)
        time.sleep(0.2)
        r["gen1_stdout_at_second_stop"] = owner.snapshot(1)
        n = s.n_events()
        t = time.monotonic()
        resp = s.c.request("restart", {"arguments": cfg}, timeout=30)
        r["restart_response"] = {"success": resp.get("success"), "message": resp.get("message"), "ms": round((time.monotonic() - t) * 1000)}
        try:
            i, st = s.stopped(after=n, timeout=10)
            tid = st["body"]["threadId"]
            fr = s.frames(tid, 1)[0]
            lv = s.vars(s.locals(fr["id"])[0]["variablesReference"])["body"]["variables"]
            r["after_restart"] = {"reason": st["body"].get("reason"), "line": fr["line"],
                                  "locals": {v["name"]: v["value"] for v in lv if v["name"] in ("n", "sum", "i")}}
        except TimeoutError:
            r["after_restart"] = "no stopped event"
        r["events_after_restart"] = [(e["event"], ((e.get("body") or {}).get("output") or (e.get("body") or {}).get("reason") or "")[:80].strip())
                                     for e in s.c.events[n:] if e["event"] not in ("module", "breakpoint")]
        th = s.c.request("threads")
        r["threads_after_restart"] = [t_["id"] for t_ in th["body"]["threads"]]
        if allow == "allow":
            s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
            n = s.n_events()
            s.c.request("continue", {"threadId": tid})
            _, ex = s.c.wait_event("exited", 15, after=n)
            r["exitCode"] = ex["body"]["exitCode"]
            time.sleep(0.3)
    finally:
        s.close()
        r["owner"] = owner.close()
        owner.remove()
    return r


SCENARIOS = {"caps": caps, "variants": variants, "basic": basic, "restart": restart, "restart_lc": restart_lc, "restart_gen": restart_gen, "restart_refuse": lambda poc: restart_gen(poc, "refuse")}

if __name__ == "__main__":
    poc = os.path.abspath(sys.argv[1])
    for name in sys.argv[2:]:
        print(json.dumps({name: SCENARIOS[name](poc)}, ensure_ascii=False, indent=1, default=str))
