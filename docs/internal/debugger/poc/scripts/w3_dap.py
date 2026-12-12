"""DBG0-W3 (Windows): a small lldb-dap session on top of the shared DAP client, and basic scenarios.

Usage: python -I -B w3_dap.py <poc_dir> <22|23> <scenario> [...]
Scenarios: caps variants basic
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
import w3_env as env  # noqa: E402

BP_LINE = 24  # m_poc.cpp: sum = add(sum, a[i]);


class Session:
    """One adapter. `host` is an optional command prefix (the adapter host)."""

    def __init__(self, poc, version, name, host=(), path=None, variables=None):
        self.poc = poc
        old = dict(os.environ)  # the shared DapClient has no env parameter: the child inherits ours
        os.environ.update({"PATH": env.child_env(path)["PATH"], **(variables or {})})
        try:
            self.c = DapClient([*host, env.lldb_dap(version)], cwd=poc,
                               log_path=os.path.join(poc, "dap-w3-%s-%s.log" % (version, name)))
        finally:
            for key in set(os.environ) - set(old):
                del os.environ[key]
            os.environ.update(old)
        self.init = self.c.request("initialize", {
            "clientID": "atc-w3", "adapterID": "lldb-dap", "pathFormat": "path", "linesStartAt1": True,
            "columnsStartAt1": True, "supportsVariableType": True, "supportsVariablePaging": True,
            "supportsRunInTerminalRequest": False, "supportsStartDebuggingRequest": False})

    def launch(self, cfg, bps=None, source=None, timeout=40):
        seq = self.c.send("launch", {"stopOnEntry": False, **cfg})
        # lldb-dap 22 sends `initialized` before it answers launch; a refused launch sends only a response.
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            if any(e["event"] == "initialized" for e in self.c.events):
                break
            if seq in self.c.responses and not self.c.responses[seq]["success"]:
                return self.c.responses[seq], None
            time.sleep(0.02)
        bp = None
        if bps:
            bp = self.c.request("setBreakpoints", {"source": {"path": source}, "breakpoints": [{"line": n} for n in bps]})
        self.c.request("configurationDone", timeout=timeout)
        return self.c.wait_response(seq, timeout), bp

    def stopped(self, after=0, timeout=20):
        return self.c.wait_event("stopped", timeout, after=after)

    def frames(self, tid, levels=5):
        return self.c.request("stackTrace", {"threadId": tid, "startFrame": 0, "levels": levels})["body"]["stackFrames"]

    def locals_ref(self, frame_id):
        return self.c.request("scopes", {"frameId": frame_id})["body"]["scopes"][0]["variablesReference"]

    def vars(self, ref, timeout=20, **kw):
        return self.c.request("variables", {"variablesReference": ref, **kw}, timeout=timeout)

    def evaluate(self, expr, frame_id=None, context="watch", timeout=30):
        args = {"expression": expr, "context": context}
        if frame_id is not None:
            args["frameId"] = frame_id
        return self.c.request("evaluate", args, timeout=timeout)

    def mark(self):
        return len(self.c.events)

    def go(self, command, tid, timeout=20):
        n = self.mark()
        self.c.request(command, {"threadId": tid}, timeout=timeout)
        return n

    def close(self, kill=False):
        if not kill:
            try:
                self.c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
            except (TimeoutError, OSError):
                kill = True
        if kill and self.c.p.poll() is None:
            self.c.p.kill()
        return self.c.close()


def exe(poc, name="m_poc"):
    return os.path.join(poc, name + ".exe")


def console(c, limit=600):
    cats = {}
    for o in c.outputs():
        cats.setdefault(o.get("category", "?"), []).append(o.get("output", ""))
    return {k: "".join(v)[-limit:] for k, v in cats.items()}


def read(path):
    try:
        with open(path, "rb") as f:
            return f.read().decode("utf-8", "replace")
    except OSError as e:
        return "<%s>" % e.strerror


def exit_code(s, timeout=20, after=0):
    try:
        return s.c.wait_event("exited", timeout, after=after)[1]["body"]["exitCode"]
    except TimeoutError:
        return "timeout"


def caps(poc, version):
    s = Session(poc, version, "caps")
    body = s.init.get("body", {})
    s.c.close()
    return body


def variants(poc, version):
    """Which launch options redirect all three streams, without any script in LLDB."""
    inp, out = os.path.join(poc, "in.txt"), {}
    q = lambda p: '"' + p.replace("\\", "\\\\") + '"'  # noqa: E731
    cases = {
        "stdio": lambda o, e: {"stdio": [inp, o, e]},
        "launchCommands": lambda o, e: {"launchCommands": ["process launch -i %s -o %s -e %s" % (q(inp), q(o), q(e))]},
        "launchCommands_stop": lambda o, e: {"launchCommands": ["process launch -s -i %s -o %s -e %s" % (q(inp), q(o), q(e))]},
        "settings_preRun": lambda o, e: {"preRunCommands": ["settings set target.%s-path %s" % (k, q(v)) for k, v in (("input", inp), ("output", o), ("error", e))]},
        "args_list": lambda o, e: {"args": ["<", inp, ">", o, "2>", e]},
        "default": lambda o, e: {},
    }
    for name, make in cases.items():
        o, e = (os.path.join(poc, "v%s-%s.%s" % (version, name, x)) for x in ("out", "err"))
        for p in (o, e):
            if os.path.exists(p):
                os.unlink(p)
        s = Session(poc, version, "variants-" + name)
        try:
            resp, _ = s.launch({"program": exe(poc), "cwd": poc, "console": "internalConsole", **make(o, e)})
            out[name] = {"launch": [resp.get("success"), resp.get("message") or (resp.get("body") or {}).get("error")],
                         "exitCode": exit_code(s, 10), "stdout": read(o), "stderr": read(e), "events": console(s.c, 300),
                         "reverse": [r["command"] for r in s.c.reverse_requests]}
        finally:
            s.close()
    return out


def basic(poc, version):
    """Breakpoint, call stack, locals, steps, watch expressions and pause, with `stdio` files."""
    o, e = os.path.join(poc, "b%s.out" % version), os.path.join(poc, "b%s.err" % version)
    src = os.path.join(poc, "m_poc.cpp")
    s = Session(poc, version, "basic")
    r = {}
    try:
        resp, bp = s.launch({"program": exe(poc), "cwd": poc, "stdio": [os.path.join(poc, "in.txt"), o, e]}, [BP_LINE], src)
        r["launch"], r["breakpoint_response"] = resp["success"], bp["body"]["breakpoints"]
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        r["stopped"] = st["body"]
        r["breakpoint_events"] = [x["body"] for x in s.c.events if x["event"] == "breakpoint"]
        r["process_event"] = [x["body"] for x in s.c.events if x["event"] == "process"]
        r["threads"] = s.c.request("threads")["body"]["threads"]
        fr = s.frames(tid, 20)
        r["stack"] = [(f["name"], f.get("line"), (f.get("source") or {}).get("path")) for f in fr]
        r["scopes"] = s.c.request("scopes", {"frameId": fr[0]["id"]})["body"]["scopes"]
        r["locals"] = [(v["name"], v.get("type"), v["value"], v.get("indexedVariables")) for v in s.vars(s.locals_ref(fr[0]["id"]))["body"]["variables"]]
        r["watch"] = {x: (lambda a: (a.get("body") or {}).get("result", a.get("message")))(s.evaluate(x, fr[0]["id"])) for x in ("a[2]", "dp[0][1]", "a.size()", "sum + n", "n * 2")}
        steps = []
        for cmd in ("stepIn", "next", "stepOut", "next", "next", "continue"):
            n = s.go(cmd, tid)
            _, ev = s.stopped(after=n)
            f = s.frames(tid, 1)[0]
            steps.append((cmd, ev["body"]["reason"], f["name"], f.get("line")))
            if cmd == "next" and len(steps) == 5:
                r["files_while_stopped"] = (read(o), read(e))
        r["steps"] = steps
        s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
        n = s.go("continue", tid)
        r["exitCode"] = exit_code(s, 15, n)
        r["stdout"], r["stderr"] = read(o), read(e)
    finally:
        r["adapter_exit"] = s.close()
        r["events"] = console(s.c)
    s = Session(poc, version, "pause")
    try:
        s.launch({"program": exe(poc, "spin"), "cwd": poc})
        time.sleep(1)
        tid = s.c.request("threads")["body"]["threads"][0]["id"]
        n = s.go("pause", tid)
        _, st = s.stopped(after=n)
        fr = s.frames(st["body"]["threadId"], 5)
        r["pause"] = {"stopped": st["body"], "stack": [(f["name"], f.get("line")) for f in fr],
                      "threads": s.c.request("threads")["body"]["threads"],
                      "main_stack": [(f["name"], f.get("line")) for f in s.frames(tid, 3)]}
    finally:
        s.close()
    return r


SCENARIOS = {"caps": caps, "variants": variants, "basic": basic}


def run(scenarios, argv):
    """Shared command line: <poc_dir> <22|23> <scenario> [...]; prints one JSON object per scenario."""
    env.utf8_stdout()
    job = env.guard_self()  # noqa: F841 - closes with the process
    poc, version = os.path.abspath(argv[0]), argv[1]
    for name in argv[2:]:
        base, _, arg = name.partition("=")
        try:
            result = scenarios[base](poc, version, *([arg] if arg else []))
        except Exception as e:  # noqa: BLE001 - report and continue with the next scenario
            import traceback
            result = {"error": repr(e), "trace": traceback.format_exc()[-700:]}
        print(json.dumps({"lldb": version, name: result}, ensure_ascii=False, indent=1, default=str))


if __name__ == "__main__":
    run(SCENARIOS, sys.argv[1:])
