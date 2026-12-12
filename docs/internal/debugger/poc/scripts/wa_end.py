"""DBG1-WA (Windows): ends of a GDB DAP session and the check at the beginning of main, without an editor.

Usage: python -I -B wa_end.py <work_root> <scenario> [...]      (<work_root> outside the repository)
Ends. Each shows the DAP events, the exit code that DAP reports, the one that Windows recorded for the
program, the exit code of GDB, the records of the host, and what the owner finds in its job.
  exit0 exit7 abort segv        the program ends by itself (segv: after a stop and a continue)
  leaves_child                  it ends and leaves a process running
  stop stop_running             `terminate`, then `disconnect`, as VS Code does for Stop
  disconnect                    `disconnect` with terminateDebuggee
  eof kill_gdb kill_host        the editor closes the streams; GDB or the host is killed while stopped
  hang                          GDB is suspended and does not answer; the owner forces the end
Check at main (the internal breakpoint of wa_hook.py; `dap_*` use stopAtBeginningOfMainSubprogram instead)
  gate                          no breakpoints: the editor must not see a stop
  gate_first gate_open gate_ctor  a breakpoint of the user on the first statement, on `int main(`, or in a
                                constructor (the program waits there for 7 s, longer than every limit)
  gate_no_stdin gate_no_stderr gate_silent   a target is missing, or the owner does not answer
  gate_broken                   the hook cannot be installed: nothing may run
  gate_crt                      the same check at mainCRTStartup, before the constructors
  dap_main dap_main_first dap_main_ctor
"""
import os
import shutil
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
import wa_win as win  # noqa: E402
from dap_client import DapClient  # noqa: E402
from wa_owner import Owner  # noqa: E402

HOST = os.path.join(env.HERE, "wa_host.py")
HOOK = os.path.join(env.HERE, "wa_hook.py")


def prepare(root):
    poc = os.path.join(root, "wa poc")
    os.makedirs(poc, exist_ok=True)
    for name in os.listdir(poc):
        if name.startswith("s-"):  # sessions that an interrupted run left
            shutil.rmtree(os.path.join(poc, name), ignore_errors=True)
    source = os.path.join(poc, "wa_main.cpp")
    shutil.copyfile(os.path.join(env.CPP, "wa_main.cpp"), source)
    with open(os.path.join(poc, "in.txt"), "wb") as file:
        file.write(b"1 2 3\n")
    built = env.build("wa_main.cpp", "wa_main.exe", poc)
    if built.returncode:
        sys.exit(built.stderr)
    return poc, env.markers(source)


class Session:
    def __init__(self, poc, marks, arguments="", breakpoints=(), fault=None, hook=True, launch=None, gate=None, host_options=()):
        self.poc, self.marks = poc, marks
        self.dir = os.path.join(poc, "s-" + uuid.uuid4().hex[:8])
        os.makedirs(self.dir)
        self.owner = Owner(self.dir, os.path.join(poc, "in.txt"), fault=fault)
        self.program = os.path.join(self.dir, "program", "main.exe")
        shutil.copyfile(os.path.join(poc, "wa_main.exe"), self.program)
        if fault is None:
            self.owner.hold_files()
        if gate:
            os.environ["ATC_WA_GATE"] = gate
        command = [win.PYTHON, "-I", "-B", "-u", HOST, "--session", self.dir, *host_options, "--", env.GDB, "-q",
                   *(["-x", HOOK] if hook else []), "-i=dap"]
        self.c = DapClient(command, cwd=poc, log_path=os.path.join(poc, "dap-wa.log"))
        os.environ.pop("ATC_WA_GATE", None)
        self.host = win.Process(self.c.p.pid, terminate=True)
        self.t0 = win.now()
        self.c.request("initialize", {"clientID": "atc-wa", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"}, 15)
        self.launch_seq = self.c.send("launch", {"program": self.program, "cwd": poc, "args": self.owner.arguments(arguments), **(launch or {})})
        self.c.wait_event("initialized")
        self.user_ids = []
        if breakpoints:
            answer = self.c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "wa_main.cpp")},
                                                       "breakpoints": [{"line": marks[name]} for name in breakpoints]})
            self.user_ids = [b.get("id") for b in answer["body"]["breakpoints"]]
        self.c.request("configurationDone")
        self.gdb = win.Process(self.owner.records(1)["process"]["pid"], terminate=True)

    def stopped(self, after=0, seconds=15):
        index, event = self.c.wait_event("stopped", seconds, after=after)
        body = event["body"]
        frame = self.c.request("stackTrace", {"threadId": body["threadId"], "levels": 1})["body"]["stackFrames"][0]
        return index, body["threadId"], {"reason": body["reason"], "hit": body.get("hitBreakpointIds"), "users": self.user_ids,
                                         "at": "%s:%s" % (frame["name"].split("(")[0], frame.get("line"))}

    def proceed(self, thread):
        after = len(self.c.events)
        self.c.request("continue", {"threadId": thread})
        return after

    def answer(self, command, arguments=None, seconds=3):
        started = win.now()
        try:
            reply = self.c.request(command, arguments, seconds)
            return {"success": reply["success"], "ms": round((win.now() - started) * 1000)}
        except (TimeoutError, OSError) as error:
            return {"failed": type(error).__name__, "connection closed": self.c.closed, "ms": round((win.now() - started) * 1000)}

    def events(self):
        shown = []
        for e in list(self.c.events):
            if e["event"] in ("module", "thread", "breakpoint", "initialized"):
                continue
            body = e.get("body") or {}
            detail = {"exited": body.get("exitCode"), "stopped": [body.get("reason"), body.get("hitBreakpointIds")],
                      "output": body.get("output", "").strip()[:90]}.get(e["event"])
            shown.append(e["event"] if detail is None else [e["event"], detail])
        return shown

    def result(self, wait_host=12):
        g = self.owner.generations.get(1) or {}
        host_gone = win.wait_for(lambda: not self.host.alive(), wait_host)
        out = {"events": self.events(), "DAP exit code": next((e["body"].get("exitCode") for e in self.c.events if e["event"] == "exited"), None)}
        out["owner confirms"] = self.owner.confirm(1) if g else None
        win.wait_for(lambda: g.get("exit") is not None or not g.get("program"), 1)
        records = self.owner.records(1)
        out.update({"program exit code (Windows)": g.get("exit"), "GDB exit code": self.gdb.exit_code(), "host exit code": self.host.exit_code() if host_gone else "running",
                    "host records": {k: {x: y for x, y in (v or {}).items() if x not in ("t", "nonce", "adapter", "start", "host", "pid", "created")} if v else None
                                     for k, v in records.items() if k != "started"},
                    "adapter lock held": win.is_locked(os.path.join(self.dir, "adapters", "1.lock")), "owner": self.owner.log})
        hook = {k: win.read(os.path.join(self.dir, "gen", "1.%s.json" % k)) for k in ("early", "passed", "failed")}
        out["hook"] = {k: {x: y for x, y in v.items() if x not in ("nonce", "t")} for k, v in hook.items() if v}
        if g.get("readers"):
            out["output"] = self.owner.output(1)
        return out

    def close(self):
        if self.host.alive():
            self.host.kill()
        self.owner.close()
        self.c.close(2)
        for process in (self.host, self.gdb):
            process.close()
        shutil.rmtree(self.dir, ignore_errors=True)


def finishes(arguments):
    def scenario(poc, marks):
        s = Session(poc, marks, arguments)
        try:
            extra = {}
            if arguments in ("segv", "abort"):
                _, thread, extra["stopped"] = s.stopped()
                s.proceed(thread)
                try:
                    s.c.wait_event("terminated", 5)
                except TimeoutError:
                    extra["after Continue"] = "the program is still there"
                    extra["terminate"] = s.answer("terminate", {})
            s.c.wait_event("terminated", 20)
            if arguments == "spawn":
                extra["left in the job before the disconnect"] = s.owner.generations[1]["job"].active()
            extra["disconnect"] = s.answer("disconnect", {"restart": False, "terminateDebuggee": False})
            return {**extra, **s.result()}
        finally:
            s.close()
    return scenario


def ended(how, arguments="exit 7", running=False):
    def scenario(poc, marks):
        s = Session(poc, marks, arguments, () if running else ("body",))
        try:
            r = {}
            if running:
                win.wait_for(lambda: "total" in s.owner.output(1)[0], 10)
            else:
                r["stopped"] = s.stopped()[2]
            started = win.now()
            if how == "stop":
                r["terminate"] = s.answer("terminate", {"restart": False})
                s.c.wait_event("terminated", 5)
                r["disconnect"] = s.answer("disconnect", {"restart": False, "terminateDebuggee": False})
            elif how == "disconnect":
                r["disconnect"] = s.answer("disconnect", {"terminateDebuggee": True})
            elif how == "eof":
                s.c.p.stdin.close()
            elif how == "kill_gdb":
                s.gdb.kill(0xC0000005)  # the code of a crash
            elif how == "kill_host":
                s.host.kill()
                time.sleep(1)
                r["1 s later"] = {"GDB runs": s.gdb.alive(), "in the job": s.owner.generations[1]["job"].active()}
            elif how == "hang":
                win.ntdll.NtSuspendProcess(int(s.gdb_suspend()))
                r["terminate"] = s.answer("terminate", {"restart": False})
                forced = win.now()
                s.owner.release()
                win.wait_for(lambda: not s.gdb.alive(), 5)
                r["ms from the released lock to the end of GDB"] = round((win.now() - forced) * 1000)
            out = {**r, **s.result()}
            out["ms until the host ended"] = round((win.now() - started) * 1000)
            return out
        finally:
            s.close()
    return scenario


def _suspend_handle(self):
    handle = win.k32.OpenProcess(0x0800 | 0x1000, False, self.gdb.pid)  # PROCESS_SUSPEND_RESUME
    if not handle:
        raise win.failed("OpenProcess")
    return handle


Session.gdb_suspend = _suspend_handle


def gate(breakpoints=(), fault=None, where=None, dap=False, pause=0):
    def scenario(poc, marks):
        s = Session(poc, marks, "exit 3", breakpoints, fault=fault, gate=where, hook=not dap,
                    launch={"stopAtBeginningOfMainSubprogram": True} if dap else None)
        try:
            r, after = {"stops": []}, 0
            while True:
                try:
                    after, thread, shown = s.stopped(after, 4 if fault else 8)
                except TimeoutError:
                    break
                g = s.owner.generations[1]
                shown["output so far"] = s.owner.output(1)[0]
                shown["allowed"] = g.get("active")
                r["stops"].append(shown)
                if fault:
                    break
                time.sleep(pause)
                after = s.proceed(thread)
            g = s.owner.generations[1]
            r["both streams connected and the program in the job, ms after its creation"] = g.get("connected_after_launch_ms")
            if fault:
                time.sleep(0.5)
                r["program is held at main"] = bool(g["program"]) and g["program"].alive()
                s.owner.release()
            else:
                r["disconnect"] = s.answer("disconnect", {"terminateDebuggee": False})
            return {**r, **s.result()}
        finally:
            s.close()
    return scenario


def broken(poc, marks):
    os.environ["ATC_WA_BREAK_HOOK"] = "1"
    try:
        s = Session(poc, marks, "exit 3")
    except (TimeoutError, OSError) as error:
        sessions = sorted((name for name in os.listdir(poc) if name.startswith("s-")), key=lambda name: os.path.getmtime(os.path.join(poc, name)))
        adapters, gen = (os.path.join(poc, sessions[-1], x) for x in ("adapters", "gen"))
        win.wait_for(lambda: win.read(os.path.join(adapters, "1.result.json")), 5)
        return {"editor": repr(error), "hook": win.read(os.path.join(gen, "1.failed.json")), "host": win.read(os.path.join(adapters, "1.end.json")),
                "program started": os.path.exists(os.path.join(gen, "1.launched.json"))}
    finally:
        del os.environ["ATC_WA_BREAK_HOOK"]
    s.close()
    return {"error": "the session started"}


SCENARIOS = {
    "exit0": finishes("exit 0"), "exit7": finishes("exit 7"), "abort": finishes("abort"), "segv": finishes("segv"), "leaves_child": finishes("spawn"),
    "stop": ended("stop"), "stop_running": ended("stop", "loop", True), "disconnect": ended("disconnect"), "eof": ended("eof"),
    "kill_gdb": ended("kill_gdb"), "kill_host": ended("kill_host"), "hang": ended("hang"),
    "gate": gate(), "gate_first": gate(("first",)), "gate_open": gate(("open",)), "gate_ctor": gate(("ctor", "body"), pause=7),
    "gate_no_stdin": gate(fault="no-stdin"), "gate_no_stderr": gate(fault="no-stderr"), "gate_silent": gate(fault="silent-go"),
    "gate_crt": gate(("ctor",), where="mainCRTStartup"),
    "gate_broken": broken, "dap_main": gate(dap=True), "dap_main_first": gate(("first",), dap=True), "dap_main_ctor": gate(("ctor",), dap=True),
}


def main():
    env.utf8_stdout()
    guard = env.guard_self()  # noqa: F841 - nothing outlives this script
    os.environ["PATH"] = env.child_env()["PATH"]
    poc, marks = prepare(env.outside_repo(sys.argv[1]))
    for name in sys.argv[2:] or SCENARIOS:
        try:
            result = SCENARIOS[name](poc, marks)
        except Exception as error:  # noqa: BLE001
            import traceback
            result = {"error": repr(error), "trace": traceback.format_exc()[-900:]}
        win.show(name, result)


if __name__ == "__main__":
    main()
