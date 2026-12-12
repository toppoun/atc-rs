"""DBG1-WA (Windows): ends, Restart and the check at main with GDB DAP in an isolated VS Code.

Usage: python -I -B wa_vscode.py <work_root> <scenario>[=<count>] [...]
<work_root> must be outside the repository. Each scenario opens its own VS Code with its own
--user-data-dir and --extensions-dir; the user's VS Code is never used, and only processes of that
instance are ended. The script is the owner (wa_owner.py), except in the owner_* scenarios.
  exit0 exit7             the program ends by itself
  stop api_stop           the Stop button, or stopDebugging, while the program is stopped
  stop_running            the Stop button while it runs
  *_slow (exit0 stop)     the host needs 400 ms more to confirm the end
  restart restart_running the Restart button twice, then the program runs to its end
  restart_unanswered      the owner does not answer the request for run 2
  restart_slow            Restart while the host needs 400 ms more to confirm the end
  restart_then_stop       the Stop button between the end of the first adapter and the second one
  kill_host kill_gdb kill_exthost kill_main owner_killed
  hang_stop               GDB is suspended; the Stop button once, and again after 4 s
  hang_owner              GDB is suspended; the owner forces the end
  gate gate_first gate_ctor gate_no_stderr   the check at main as the editor sees it
With a count, the session is repeated in the same window, to see how often something happens.
"""
import json
import os
import shutil
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
import wa_win as win  # noqa: E402
from poc_env import CODE  # noqa: E402
from wa_owner import Owner  # noqa: E402

EXT = os.path.join(env.POC, "vscode-ext-wa")


class Editor:
    def __init__(self, work):
        self.root = os.path.join(work, "vscwa", uuid.uuid4().hex[:8])
        self.ws, self.state = os.path.join(self.root, "ws 1"), os.path.join(self.root, "state")
        os.makedirs(self.ws)
        os.makedirs(os.path.join(self.state, "sessions"))
        self.source = os.path.join(self.ws, "wa_main.cpp")
        shutil.copyfile(os.path.join(env.CPP, "wa_main.cpp"), self.source)
        self.marks = env.markers(self.source)
        with open(os.path.join(self.ws, "in.txt"), "wb") as f:
            f.write(b"1 2 3\n")
        built = subprocess.run([env.GXX, "-std=c++23", "-O2", "-g", "-O0", self.source, "-o", os.path.join(self.root, "main.exe")],
                               cwd=self.ws, env=env.child_env(), capture_output=True, text=True)
        if built.returncode:
            raise RuntimeError(built.stderr)
        user, extensions = os.path.join(self.root, "u"), os.path.join(self.root, "e")
        os.makedirs(os.path.join(user, "User"))
        os.makedirs(extensions)
        with open(os.path.join(user, "User", "settings.json"), "w") as f:
            json.dump({"security.workspace.trust.enabled": False, "telemetry.telemetryLevel": "off", "update.mode": "none",
                       "extensions.autoCheckUpdates": False, "extensions.ignoreRecommendations": True,
                       "workbench.startupEditor": "none", "chat.disableAIFeatures": True}, f)
        e = {**env.child_env(), "ATC_WA_STATE": self.state, "ATC_WA_PYTHON": win.PYTHON, "ATC_WA_GDB": env.GDB,
             "ATC_WA_HOST": os.path.join(env.HERE, "wa_host.py"), "ATC_WA_HOOK": os.path.join(env.HERE, "wa_hook.py")}
        e.pop("ELECTRON_RUN_AS_NODE", None)
        self.proc = subprocess.Popen([CODE, "--user-data-dir", user, "--extensions-dir", extensions, "--extensionDevelopmentPath", EXT, "--new-window",
                                      "--disable-workspace-trust", "--skip-welcome", "--skip-release-notes", self.ws],
                                     env=e, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if not win.wait_for(lambda: os.path.exists(os.path.join(self.state, "active")), 60, 0.1):
            raise RuntimeError("the extension did not start")

    def quit(self):
        tree = env.descendants(self.proc.pid)
        open(os.path.join(self.state, "quit"), "w").close()
        try:
            self.proc.wait(20)
            how = "quit"
        except subprocess.TimeoutExpired:
            self.proc.kill()
            how = "killed"
        win.wait_for(lambda: not any(x.alive() for x in tree), 5, 0.05)
        for x in tree:
            if x.alive():  # the open handle keeps the number from being reused
                subprocess.run(["taskkill", "/F", "/PID", str(x.pid)], capture_output=True)
            x.close()
        return how


class Run:
    """One session in an editor, with this script as its owner."""

    def __init__(self, editor, arguments="exit 0", breakpoints=(), fault=None, host_options=(), owner_process=False):
        self.editor = editor
        self.dir = os.path.join(editor.state, "sessions", "s" + uuid.uuid4().hex)
        os.makedirs(self.dir)
        stdin = os.path.join(editor.ws, "in.txt")
        self.owner = self.process = None
        if owner_process:
            self.process = subprocess.Popen([win.PYTHON, "-I", "-B", "-u", os.path.join(env.HERE, "wa_owner.py"), "serve", self.dir, stdin],
                                            stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            redirections = json.loads(self.process.stdout.readline())["arguments"]
        else:
            self.owner = Owner(self.dir, stdin, fault=fault)
            redirections = self.owner.arguments()
        program = os.path.join(self.dir, "program", "main.exe")
        shutil.copyfile(os.path.join(editor.root, "main.exe"), program)
        self.t0 = win.now()
        win.publish(os.path.join(self.dir, "request.json"), {
            "program": program, "args": arguments + " " + redirections, "cwd": editor.ws, "hostOptions": list(host_options),
            "breakpoints": [{"source": editor.source, "line": editor.marks[name]} for name in breakpoints]})

    def trace(self):
        try:
            with open(os.path.join(self.dir, "trace.jsonl"), encoding="utf-8") as f:
                return [json.loads(line) for line in f.read().splitlines()]
        except (FileNotFoundError, ValueError):
            return []

    def wait(self, event, count=1, seconds=30, **match):
        return win.wait_for(lambda: len([e for e in self.trace() if e["event"] == event and all(e.get(k) == v for k, v in match.items())]) >= count, seconds, 0.02)

    def command(self, name):
        path = os.path.join(self.dir, "control")
        with open(path + ".tmp", "w") as f:
            f.write(name)
        os.rename(path + ".tmp", path)

    def processes(self, adapter=1):
        started = win.read(os.path.join(self.dir, "adapters", "%d.started.json" % adapter))
        gdb = win.read(os.path.join(self.dir, "adapters", "%d.process.json" % adapter))
        return win.Process(started["host"], terminate=True), win.Process(gdb["pid"], terminate=True)

    def timeline(self):
        """Everything that was recorded with a time, in one order (seconds since the request)."""
        rows = [(e.pop("t"), "editor", e.pop("event"), {k: v for k, v in e.items() if v is not None and k != "session"}) for e in self.trace()]
        for place in ("adapters", "gen"):
            for name in os.listdir(os.path.join(self.dir, place)):
                if name.endswith(".json"):
                    value = win.read(os.path.join(self.dir, place, name))
                    detail = {k: v for k, v in value.items() if k in ("how", "code", "cause", "reclaimed", "proceed", "refused", "message", "hostJob")}
                    if "t" in value:
                        rows.append((value["t"], "file", "%s/%s" % (place, name[:-5]), detail))
        if self.owner:
            rows += [(self.owner.t0 + t, "owner", what, {}) for t, what in self.owner.log]
        rows.sort(key=lambda row: row[0])
        return ["%7.3f %-6s %s%s" % (t - self.t0, who, what, " " + json.dumps(detail, ensure_ascii=False) if detail else "") for t, who, what, detail in rows]

    def close(self):
        if self.owner:
            self.owner.close()
        if self.process:
            self.process.kill()
            self.process.wait()


def finish(run, starts=1, wait=15):
    """Waits for the end of the last adapter, then looks at everything as the owner does."""
    ended = run.wait("onExit", seconds=wait, start=starts)
    time.sleep(0.8)
    out = {"editor reported the end of the host": bool(ended)}
    if run.owner:
        out["owner confirms"] = {n: run.owner.confirm(n) for n in run.owner.generations}
        out["program exit codes (Windows)"] = {n: g["exit"] for n, g in run.owner.generations.items()}
        out["output"] = {n: run.owner.output(n) for n in run.owner.generations}
        out["records of the hosts"] = {a: [k for k, v in run.owner.records(a).items() if v] for a in range(1, starts + 1)}
    out["timeline"] = "\n    " + "\n    ".join(run.timeline())
    return out


def simple(arguments="exit 0", breakpoints=(), command=None, options=(), running=False):
    def scenario(editor, count):
        if count > 1:
            return repeated(editor, count, arguments, breakpoints, command, options)
        run = Run(editor, arguments, breakpoints, host_options=options)
        try:
            if command:
                run.wait("process" if running else "stopped")
                time.sleep(0.7)
                run.command(command)
            return finish(run)
        finally:
            run.close()
    return scenario


def repeated(editor, count, arguments, breakpoints, command, options):
    """How often the host could write its records before VS Code killed it."""
    tally, gaps = {}, []
    for _ in range(count):
        run = Run(editor, arguments, breakpoints, host_options=options)
        try:
            if command:
                run.wait("stopped")
                time.sleep(0.3)
                run.command(command)
            run.wait("onExit")
            time.sleep(0.3)
            records = run.owner.records(1)
            events = {e["event"]: e for e in run.trace()}
            key = "end: %s, result: %s, disconnect answered: %s, onExit code: %s" % (
                bool(records["end"]), bool(records["result"]), "< disconnect" in events, events.get("onExit", {}).get("code"))
            tally[key] = tally.get(key, 0) + 1
            if not (records["end"] and "< disconnect" in events) and "example" not in tally:
                errors = [open(os.path.join(run.dir, "adapters", n), encoding="utf-8").read() for n in os.listdir(os.path.join(run.dir, "adapters")) if n.startswith("error-")]
                tally["example"] = "\n    " + "\n    ".join([*run.timeline(), *errors])
            gone = run.owner.confirm(1)
            tally["confirmed by the owner alone"] = tally.get("confirmed by the owner alone", 0) + bool(gone["gone"])
            if "onWillStopSession" in events and "onExit" in events:
                gaps.append((events["onExit"]["t"] - events["onWillStopSession"]["t"]) * 1000)
        finally:
            run.close()
        time.sleep(0.5)
    gaps.sort()
    tally["ms from onWillStopSession to onExit"] = [round(gaps[0]), round(gaps[len(gaps) // 2]), round(gaps[-1])] if gaps else None
    return tally


def restart(running=False, fault=None, options=()):
    def scenario(editor, count):
        run = Run(editor, "loop" if running else "exit 5", () if running else ("body",), fault=fault, host_options=options)
        try:
            for start in (1, 2) if not fault else (1,):
                run.wait("process" if running else "stopped", start=start)
                time.sleep(0.7)
                run.command("restart button")
            if fault:
                run.wait("onExit", start=2, seconds=20)
                return finish(run, 2)
            run.wait("process" if running else "stopped", start=3)
            time.sleep(0.5)
            run.command("stop button" if running else "continue")
            return finish(run, 3)
        finally:
            run.close()
    return scenario


def stop_in_between(editor, count):
    """Stop after the first adapter ended and before the second one starts."""
    run = Run(editor, "exit 5", ("body",))
    try:
        run.wait("stopped")
        time.sleep(0.7)
        run.command("restart button")
        run.wait("> disconnect")
        run.command("stop button")
        run.wait("stopped", start=2, seconds=4)
        time.sleep(1)
        second = os.path.exists(os.path.join(run.dir, "adapters", "2.started.json"))
        out = {"a second adapter was started": second}
        if second:
            run.command("stop button")
        out.update(finish(run, 2 if second else 1))
        return out
    finally:
        run.close()


def end_by(how):
    def scenario(editor, count):
        run = Run(editor, "exit 0", ("body",), owner_process=how == "owner_killed")
        try:
            run.wait("stopped")
            time.sleep(0.7)
            host, gdb = run.processes()
            started, r = win.now(), {}
            if how == "kill_host":
                host.kill()
                time.sleep(0.3)
                r["0.3 s later GDB runs"] = gdb.alive()
            elif how == "kill_gdb":
                gdb.kill(0xC0000005)
            elif how == "kill_exthost":
                parent = next(ppid for pid, ppid, _ in env.process_table() if pid == host.pid)
                win.Process(parent, terminate=True).kill()
            elif how == "kill_main":
                editor.proc.kill()
            elif how == "owner_killed":
                run.process.kill()
            elif how in ("hang_stop", "hang_owner"):
                suspend = win.k32.OpenProcess(0x0800, False, gdb.pid)
                win.ntdll.NtSuspendProcess(suspend)
                run.command("stop button")
                if how == "hang_stop":
                    time.sleep(4)
                    r["4 s after the first Stop"] = {"host runs": host.alive()}
                    run.command("stop button")
                else:
                    time.sleep(2)
                    started = win.now()
                    run.owner.release()
            win.wait_for(lambda: not host.alive() and (how == "kill_host" or not gdb.alive()), 10)
            r["ms until host and GDB ended"] = round((win.now() - started) * 1000)
            r["acted at"] = round(started - run.t0, 3)
            r.update(finish(run, wait=6))
            r["program file can be removed"] = not _in_use(os.path.join(run.dir, "program", "main.exe"))
            return r
        finally:
            run.close()
    return scenario


def _in_use(path):
    try:
        os.remove(path)
        return False
    except OSError:
        return True


def check(breakpoints=(), fault=None):
    def scenario(editor, count):
        run = Run(editor, "exit 3", breakpoints, fault=fault)
        try:
            for n in range(len(breakpoints)):
                run.wait("stopped", count=n + 1)
                time.sleep(1.5)
                run.command("continue")
            if fault:
                win.wait_for(lambda: os.path.exists(os.path.join(run.dir, "gen", "1.failed.json")), 15)
                time.sleep(1)
                run.owner.release()
            return finish(run)
        finally:
            run.close()
    return scenario


SLOW = ("--delay-result", "400")
SCENARIOS = {
    "exit0": simple(), "exit7": simple("exit 7"), "stop": simple(breakpoints=("body",), command="stop button"),
    "api_stop": simple(breakpoints=("body",), command="stopDebugging"), "stop_running": simple("loop", command="stop button", running=True),
    "exit0_slow": simple(options=SLOW), "stop_slow": simple(breakpoints=("body",), command="stop button", options=SLOW),
    "restart": restart(), "restart_running": restart(running=True), "restart_unanswered": restart(fault="silent-2"),
    "restart_slow": restart(options=SLOW), "restart_then_stop": stop_in_between,
    "gate": check(), "gate_first": check(("first",)), "gate_ctor": check(("ctor",)), "gate_no_stderr": check(fault="no-stderr"),
}
for _how in ("kill_host", "kill_gdb", "kill_exthost", "kill_main", "owner_killed", "hang_stop", "hang_owner"):
    SCENARIOS[_how] = end_by(_how)


def main():
    env.utf8_stdout()
    guard = env.guard_self()  # noqa: F841 - nothing outlives this script
    work = env.outside_repo(sys.argv[1])
    for item in sys.argv[2:]:
        name, _, count = item.partition("=")
        editor = None
        try:
            editor = Editor(work)
            result = SCENARIOS[name](editor, int(count or 1))
        except Exception:  # noqa: BLE001
            import traceback
            result = {"error": traceback.format_exc()[-900:]}
        finally:
            if editor:
                how = editor.quit()
        result["VS Code"] = how if editor else "-"
        win.show(item, result)
        if editor:
            shutil.rmtree(editor.root, ignore_errors=True)


if __name__ == "__main__":
    main()
