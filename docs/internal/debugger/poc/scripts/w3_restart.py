"""DBG0-W3 (Windows): launch methods, named pipes, Restart and generations with lldb-dap.

Usage: python -I -B w3_restart.py <poc_dir> <22|23> <scenario>[=<method>] [...]
Methods (how lldb-dap starts the debuggee):
  stdio    the `stdio` launch option with fixed pipe names (no generation handshake)
  script   launchCommands: `platform shell` runs the requester, `command source` starts the process.
           Works in an LLDB without Python
  hook     launchCommands: m_lldb_gen.py inside LLDB (needs Python)
Scenarios:
  hooks            which launch options run again for `restart` (markers on the Debug Console)
  once=<method>    one run to the end: stdin, stdout, stderr, cwd, exit code, pipe client
  restart=<method> Restart at the second stop; both generations' outputs, events, input position
  refuse=<method>  the owner refuses generation 2
  silent=<method>  the owner does not answer for generation 2
  fault=<method>:<no-stdin|no-stderr|no-stderr-2>   a redirection target that cannot be opened
  stdio_fault      `stdio` with an input file or an output pipe that does not exist
  stdio_restart    `stdio`: what Restart does when nobody re-creates the pipes, and when somebody does
  gdb_entry        gdb -i=dap (the version is not used): stop at the beginning of main and look at the
                   pipes before the program continues; complete and incomplete redirections. Global
                   constructors have already run at that point
"""
import os
import shutil
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
from w3_dap import BP_LINE, Session, console, exe, exit_code, run  # noqa: E402
from w3_owner import LIMIT, Owner, lldb_quote  # noqa: E402

HOOK = os.path.join(env.HERE, "w3_lldb_gen.py")
OWNER = os.path.join(env.HERE, "w3_owner.py")


def requester_env(sdir):
    """`platform shell` escapes spaces with a backslash, also on Windows, so no argument with a space
    reaches cmd.exe. The whole command line travels in a variable of the adapter, which cmd.exe expands."""
    command = lambda verb: " ".join('"%s"' % x for x in (sys.executable, "-I", "-B", OWNER, verb, sdir))  # noqa: E731
    return {"ATC_W3_ARM": command("arm"), "ATC_W3_CHECK": command("check")}


def launch_config(poc, sdir, method, program="m_poc"):
    """`!` ends the list at a failing command and fails the launch, but a `platform shell` never counts as
    failed: each one is followed by a `command source` of the file that it writes on success."""
    if method == "hook":
        cmds = ["!command script import %s" % lldb_quote(HOOK), "!atc-gen-launch %s" % sdir]
    else:
        source = lambda name: "!command source -e true -s true %s" % lldb_quote(os.path.join(sdir, name))  # noqa: E731
        cmds = ["platform shell -h -t 20 -- %ATC_W3_ARM%", source("launch.lldb"),
                "platform shell -h -t 10 -- %ATC_W3_CHECK%", source("checked.lldb")]  # still at the entry point
    return {"program": exe(poc, program), "cwd": poc, "launchCommands": cmds}


def new_owner(poc, name, **kw):
    sdir = os.path.join(poc, "sess-%s-%s" % (name, uuid.uuid4().hex[:6]))
    kw.setdefault("stdin_path", os.path.join(poc, "in.txt"))
    kw.setdefault("cwd", poc)
    return Owner(sdir, **kw)


def events(s, start):
    out = []
    for e in s.c.events[start:]:
        b = e.get("body") or {}
        if e["event"] in ("module", "capabilities", "invalidated", "memory"):
            continue
        detail = {"output": (b.get("output") or "").strip()[:110], "stopped": b.get("reason"), "exited": b.get("exitCode"),
                  "process": b.get("systemProcessId"), "breakpoint": (b.get("breakpoint") or {}).get("verified")}.get(e["event"])
        out.append([e["event"], detail])
    return out


def reply(r):
    b = r.get("body") or {}
    return [r["success"], r.get("message") or (b.get("error") or {}).get("format")]


def top(s, tid):
    f = s.frames(tid, 1)[0]
    loc = {v["name"]: v["value"] for v in s.vars(s.locals_ref(f["id"]))["body"]["variables"] if v["name"] in ("n", "sum", "i")}
    return [f["name"], f.get("line"), loc]


def hooks(poc, version):
    """launchCommands, preRunCommands and the rest: which run once, which run for every Restart."""
    src = os.path.join(poc, "m_poc.cpp")
    out = {}
    for label, extra in {"stdio": {"stdio": [os.path.join(poc, "in.txt"), None, None]}, "launchCommands": None}.items():
        # A harmless setting: LLDB echoes the command on the Debug Console, with or without Python.
        mark = lambda x: "settings set target.arg0 MARK-%s" % x  # noqa: E731
        cfg = {"program": exe(poc), "cwd": poc, "initCommands": [mark("init")], "preRunCommands": [mark("preRun")], "postRunCommands": [mark("postRun")]}
        if extra:
            cfg.update(extra)
        else:
            cfg["launchCommands"] = [mark("launch"), "process launch -s -i %s" % lldb_quote(os.path.join(poc, "in.txt"))]
        s = Session(poc, version, "hooks-" + label)
        try:
            s.launch(cfg, [BP_LINE], src)
            s.stopped()
            first = "".join(o.get("output", "") for o in s.c.outputs())
            n = s.mark()
            r = s.c.request("restart", {"arguments": cfg}, timeout=30)
            s.stopped(after=n)
            time.sleep(0.5)
            second = "".join((e["body"].get("output") or "") for e in s.c.events[n:] if e["event"] == "output")
            names = ("init", "preRun", "launch", "postRun")
            out[label] = {"first": [x for x in names if "MARK-" + x in first], "restart": [x for x in names if "MARK-" + x in second], "reply": reply(r),
                          "events": [e[0] for e in events(s, n) if e[0] != "output"]}
        finally:
            s.close()
    return out


def once(poc, version, method="script", program="m_poc", owner=None, bps=None, src=None, on_stop=None):
    o = owner or new_owner(poc, "once")
    s = Session(poc, version, "once-" + method, variables=requester_env(o.dir))
    r = {}
    try:
        t = time.monotonic()
        resp, _ = s.launch(launch_config(poc, o.dir, method, program), bps, src)
        r["launch"] = reply(resp) + ["%d ms" % ((time.monotonic() - t) * 1000)]
        if resp["success"]:
            if on_stop:
                r["on_stop"] = on_stop(s, o)
            r["exitCode"] = exit_code(s, 20)
            time.sleep(0.2)
        r["process"] = [e["body"].get("systemProcessId") for e in s.c.events if e["event"] == "process"]
        r["adapter_pid"] = s.c.p.pid
        r["stopped"] = [e["body"].get("reason") for e in s.c.events if e["event"] == "stopped"]
        r["still_running"] = [k.name for k in env.descendants(s.c.p.pid) if k.name.lower().startswith(("m_", "w2_", "spin"))]
    finally:
        s.close()
        r["console"] = console(s.c, 500).get("console")
        r["pipes"] = o.close()
        r["owner"] = o.log
        shutil.rmtree(o.dir, ignore_errors=True)
    return r


def restart(poc, version, method="script", **owner_args):
    o = new_owner(poc, "restart", **owner_args)
    s = Session(poc, version, "restart-" + method, variables=requester_env(o.dir))
    src = os.path.join(poc, "m_poc.cpp")
    cfg = launch_config(poc, o.dir, method)
    r = {}
    try:
        resp, _ = s.launch(cfg, [BP_LINE], src)
        r["launch"] = reply(resp)
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        r["first_stop"] = [st["body"]["reason"], *top(s, tid)]
        n = s.go("continue", tid)
        s.stopped(after=n)
        time.sleep(0.2)
        r["gen1_stdout_at_second_stop"] = o.text(1)
        adapter = s.c.p.pid
        old = env.descendants(adapter)
        n, t = s.mark(), time.monotonic()
        resp = s.c.request("restart", {"arguments": cfg}, timeout=40)
        r["restart"] = reply(resp) + ["%d ms" % ((time.monotonic() - t) * 1000)]
        try:
            _, st = s.stopped(after=n, timeout=8)
            tid = st["body"]["threadId"]
            r["after_restart"] = [st["body"]["reason"], *top(s, tid)]
            s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
            n2 = s.go("continue", tid)
            r["exitCode"] = exit_code(s, 15, n2)
            time.sleep(0.2)
        except TimeoutError:
            r["after_restart"] = "no stop within 8 s"
        r["events_after_restart"] = events(s, n)
        r["old_processes_alive"] = [k.name for k in old if k.alive() and k.name == "m_poc.exe"]
        r["debuggees_now"] = [k.name for k in env.descendants(adapter) if k.name == "m_poc.exe"]
        r["adapter_exited"] = s.c.p.poll()
    finally:
        s.close()
        r["pipes"] = o.close()
        r["owner"] = o.log
        shutil.rmtree(o.dir, ignore_errors=True)
    return r


def fault(poc, version, spec="script:no-stderr"):
    method, kind = spec.split(":")
    if kind.endswith("-2"):
        return restart(poc, version, method, fault=kind)
    return once(poc, version, method, owner=new_owner(poc, "fault", fault=kind))


def stdio_fault(poc, version):
    from w2_pipe_server import PipeReader
    out = {}
    missing = r"\\.\pipe\atc-dbg-missing-" + uuid.uuid4().hex[:12]
    for label in ("no stdin", "no stdout", "no stderr"):
        pipe = r"\\.\pipe\atc-dbg-" + uuid.uuid4().hex[:24]
        reader = PipeReader(pipe, LIMIT)
        inp = os.path.join(poc, "in.txt")
        stdio = {"no stdin": [inp + ".missing", pipe, None], "no stdout": [inp, missing, pipe], "no stderr": [inp, pipe, missing]}[label]
        s = Session(poc, version, "stdio-fault")
        r = out[label] = {}
        try:
            r["launch"] = reply(s.launch({"program": exe(poc), "cwd": poc, "stdio": stdio})[0])
            r["exitCode"] = exit_code(s, 5)
            r["still_running"] = [k.name for k in env.descendants(s.c.p.pid) if k.name == "m_poc.exe"]
            r["console"] = console(s.c, 260).get("console")
        finally:
            s.close()
            r["connected_stream"] = [reader.total, [e[:2] for e in reader.events], bytes(reader.retained[:80]).decode(errors="replace")]
            reader.close()
    return out


def stdio_restart(poc, version):
    """`stdio` has fixed names: the old names are all that lldb-dap can open again."""
    from w2_pipe_server import PipeReader
    src = os.path.join(poc, "m_poc.cpp")
    out = {}
    for mode in ("nobody re-creates", "re-created when the old pipe breaks"):
        base = r"\\.\pipe\atc-dbg-" + uuid.uuid4().hex[:24]
        names = [base + "-out", base + "-err"]
        gens = [[PipeReader(x, LIMIT) for x in names]]
        stop = threading.Event()

        def rearm():
            while not stop.wait(0.001):
                if all(x.done.is_set() for x in gens[0]):
                    for x in gens[0]:
                        x.close()
                    gens.append([PipeReader(x, LIMIT) for x in names])
                    return

        if mode.startswith("re-created"):
            threading.Thread(target=rearm, daemon=True).start()
        cfg = {"program": exe(poc), "cwd": poc, "stdio": [os.path.join(poc, "in.txt"), *names]}
        s = Session(poc, version, "stdio-restart")
        r = out[mode] = {}
        try:
            s.launch(cfg, [BP_LINE], src)
            _, st = s.stopped()
            n = s.go("continue", st["body"]["threadId"])
            s.stopped(after=n)
            n = s.mark()
            r["restart"] = reply(s.c.request("restart", {"arguments": cfg}, timeout=30))
            try:
                _, st = s.stopped(after=n, timeout=6)
                r["after_restart"] = top(s, st["body"]["threadId"])
                s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
                n2 = s.go("continue", st["body"]["threadId"])
                r["exitCode"] = exit_code(s, 10, n2)
            except TimeoutError:
                r["after_restart"] = "no stop within 6 s"
            r["events"] = events(s, n)
            r["debuggees_now"] = [k.name for k in env.descendants(s.c.p.pid) if k.name == "m_poc.exe"]
        finally:
            stop.set()
            s.close()
            r["outputs"] = [[[x.total, bytes(x.retained[:60]).decode(errors="replace"), [e[:2] for e in x.events]] for x in g] for g in gens]
            for x in gens[-1]:
                x.close()
    return out


def gdb_entry(poc, version):
    """GDB runs the program without any redirection when one target cannot be opened, and reports nothing.
    With stopAtBeginningOfMainSubprogram the owner can see that before the body of main runs, but after
    the initialization of globals and their constructors."""
    from dap_client import DapClient
    from w2_pipe_server import PipeReader
    out = {}
    for label in ("complete", "no stdin", "no stderr"):
        base = r"\\.\pipe\atc-dbg-" + uuid.uuid4().hex[:24]
        readers = [PipeReader(base + x, LIMIT) for x in (("-out",) if label == "no stderr" else ("-out", "-err"))]
        stdin = os.path.join(poc, "in.txt") + (".missing" if label == "no stdin" else "")
        old = os.environ["PATH"]
        os.environ["PATH"] = env.child_env()["PATH"]
        c = DapClient([env.GDB, "-q", "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-w3-gdb-entry.log"))
        os.environ["PATH"] = old
        r = out[label] = {}
        try:
            c.request("initialize", {"clientID": "atc-w3", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
            seq = c.send("launch", {"program": exe(poc), "cwd": poc, "stopAtBeginningOfMainSubprogram": True,
                                    "args": '< "%s" > %s-out 2> %s-err' % (stdin, base, base)})
            c.wait_event("initialized")
            c.request("configurationDone")
            r["launch"] = c.wait_response(seq, 20)["success"]
            _, st = c.wait_event("stopped", 15)
            f = c.request("stackTrace", {"threadId": st["body"]["threadId"], "levels": 1})["body"]["stackFrames"][0]
            r["stopped"] = [st["body"]["reason"], f["name"], f.get("line")]
            time.sleep(0.2)
            # Connected and still open: the program holds the other end. Connected and closed: GDB gave up.
            r["pipes at main"] = [{"connected": x.client_pid is not None, "still open": not x.done.is_set(), "bytes": x.total} for x in readers]
            n = len(c.events)
            c.request("continue", {"threadId": st["body"]["threadId"]})
            r["exit after continue"] = c.wait_event("exited", 10, after=n)[1]["body"].get("exitCode")
            time.sleep(0.2)
            r["received"] = [x.total for x in readers]
        except TimeoutError as e:
            r["error"] = repr(e)
        finally:
            c.p.kill()
            c.close()
            for x in readers:
                x.close()
    return out


SCENARIOS = {"hooks": hooks, "gdb_entry": gdb_entry, "once": once, "restart": restart, "fault": fault, "stdio_fault": stdio_fault, "stdio_restart": stdio_restart,
             "refuse": lambda p, v, m="script": restart(p, v, m, policy="refuse"),
             "silent": lambda p, v, m="script": restart(p, v, m, fault="silent")}

if __name__ == "__main__":
    run(SCENARIOS, sys.argv[1:])
