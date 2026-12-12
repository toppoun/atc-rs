"""DBG0-W3 (Windows): drive isolated VS Code instances with vscode-ext-w3 and lldb-dap.

Usage: python -I -B w3_vscode.py <work_root> <22|23> <scenario> [...]
scenarios: claim steps restart restart_refuse restart_silent cancel stop kill_adapter kill_exthost
           kill_main kill_host owner_killed screen screen_summaries screen_garbage screen_pause
<work_root> must be outside the repository; profiles, binaries and screenshots are written there.
Each instance gets its own --user-data-dir and --extensions-dir; the user's VS Code is never used. The
workspace directory name has Japanese characters and a space. The debug binary is built into the
session directory, the debuggee's cwd is the workspace. Every adapter runs inside w3_adapter_host.py.
Processes are ended only through handles of this script's own VS Code process tree.
The screen scenarios read that window through --remote-debugging-port (m_cdp.js) and save pictures
under <work_root>/vscw3. Do not add them to the repository.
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
from poc_env import CODE  # noqa: E402
from w3_locals import SUMMARIES  # noqa: E402
from w3_owner import Owner  # noqa: E402
from w3_reap import lock_free  # noqa: E402

EXT = os.path.join(env.POC, "vscode-ext-w3")
OWNER = os.path.join(env.HERE, "w3_owner.py")
NODE = os.environ.get("ATC_W3_NODE") or shutil.which("node") or "node"
PORT = int(os.environ.get("ATC_W3_CDP_PORT", "9341"))
DEBUG_NAMES = ("lldb-dap.exe", "lldb-server.exe", "main.exe")


class Ctx:
    def __init__(self, work, version):
        self.version, self.root = version, os.path.join(work, "vscw3", "%s-%s" % (version, uuid.uuid4().hex[:6]))
        self.ws, self.state = os.path.join(self.root, "ws 作業"), os.path.join(self.root, "state")
        os.makedirs(self.ws)
        os.makedirs(os.path.join(self.state, "sessions"))
        for name in ("m_poc.cpp", "m_locals.cpp", "w3_spawn.cpp", "spin.cpp"):
            shutil.copyfile(os.path.join(env.CPP, name), os.path.join(self.ws, name))
        with open(os.path.join(self.ws, "in.txt"), "wb") as f:
            f.write(env.INPUTS["in.txt"])
        self.owners, self.editors = [], []

    def publish(self, mode, source="m_poc.cpp", bp="", args=(), protocol=1, workspace=None, program_path=None,
                hold_lock=True, owner_process=False, summaries=False, **owner_args):
        sid = "s-" + uuid.uuid4().hex[:8]
        sdir = os.path.join(self.state, "sessions", sid)
        stdin = os.path.join(self.ws, "in.txt")
        if owner_process:
            owner = subprocess.Popen([sys.executable, "-I", "-B", "-u", OWNER, "serve", sdir, stdin, self.ws, *args],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            owner.stdout.readline()
        else:
            owner = Owner(sdir, stdin, self.ws, args, **owner_args)
            self.owners.append(owner)
        program = os.path.join(sdir, "main.exe")
        # As atc-rs compiles: cwd = the Contest directory, absolute source path; output and TEMP are ASCII.
        build_env = {**env.child_env(), "TEMP": sdir, "TMP": sdir}
        r = subprocess.run([env.GXX, "-std=c++23", "-O2", "-Wall", "-Wextra", "-g", "-O0", os.path.join(self.ws, source), "-o", program],
                           cwd=self.ws, env=build_env, capture_output=True)
        if r.returncode:
            raise RuntimeError(r.stderr.decode("utf-8", "replace")[-400:])
        if not hold_lock:
            owner.close()
            self.owners.remove(owner)
        poc = {"mode": mode, "summaries": SUMMARIES if summaries else []}
        if bp:
            src = os.path.join(self.ws, source)
            poc["breakpoint"] = {"source": src, "line": bp if isinstance(bp, int) else env.markers(src)[bp]}
        req = {"protocol": protocol, "sessionId": sid, "workspaceRoot": workspace or self.ws,
               "program": program_path or program, "cwd": self.ws, "poc": poc}
        tmp = os.path.join(sdir, "request.json.tmp")
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(req, f, ensure_ascii=False)
        os.rename(tmp, os.path.join(sdir, "request.json"))  # fails if a request exists (Windows)
        return sid, sdir, owner

    def statuses(self, sdir):
        d = os.path.join(sdir, "status")
        out = []
        for name in sorted(os.listdir(d)) if os.path.isdir(d) else []:
            if name.endswith(".json"):
                with open(os.path.join(d, name), encoding="utf-8") as f:
                    out.append(json.load(f))
        return out

    def wait(self, sdir, event, timeout=60, count=1):
        end = time.time() + timeout
        while time.time() < end:
            if sum(1 for s in self.statuses(sdir) if s["event"] == event) >= count:
                return True
            time.sleep(0.1)
        return False

    def brief(self, sdir):
        return [" ".join([s["event"]] + ["%s=%s" % (k, v) for k, v in s.items() if k not in ("instance", "event") and v is not None])
                for s in self.statuses(sdir)]

    def close(self):
        for e in self.editors:
            e.quit()
        for o in self.owners:
            o.close()


class Editor:
    def __init__(self, ctx, instance="i1", cdp=False):
        self.ctx, self.instance, self.code = ctx, instance, None
        base = os.path.join(ctx.root, "p-" + instance)
        user, exts = os.path.join(base, "u"), os.path.join(base, "e")
        os.makedirs(os.path.join(user, "User"))
        os.makedirs(exts)
        with open(os.path.join(user, "User", "settings.json"), "w") as f:
            json.dump({"security.workspace.trust.enabled": False, "telemetry.telemetryLevel": "off", "update.mode": "none",
                       "extensions.autoCheckUpdates": False, "extensions.ignoreRecommendations": True,
                       "workbench.startupEditor": "none", "chat.disableAIFeatures": True}, f)
        e = dict(os.environ)
        e.update({"ATC_W3_STATE": ctx.state, "ATC_W3_INSTANCE": instance, "ATC_W3_LLDB_DAP": env.lldb_dap(ctx.version),
                  "ATC_W3_PY": sys.executable, "ATC_W3_UCRT_BIN": env.UCRT, "ATC_W3_OWNER_SCRIPT": OWNER,
                  "ATC_W3_HOST_SCRIPT": os.path.join(env.HERE, "w3_adapter_host.py")})
        cmd = [CODE, "--user-data-dir", user, "--extensions-dir", exts, "--extensionDevelopmentPath", EXT, "--new-window",
               "--disable-workspace-trust", "--skip-welcome", "--skip-release-notes"]
        if cdp:
            cmd.append("--remote-debugging-port=%d" % PORT)
        self.proc = subprocess.Popen(cmd + [ctx.ws], env=e, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        ctx.editors.append(self)

    def result(self):
        p = os.path.join(self.ctx.state, "results", self.instance + ".json")
        for _ in range(10):
            try:
                with open(p, encoding="utf-8") as f:
                    return json.load(f)
            except (OSError, ValueError):
                time.sleep(0.2)
        return {}

    def tree(self):
        return env.descendants(self.proc.pid)

    def quit(self):
        if self.code is None:
            tree = self.tree()
            open(os.path.join(self.ctx.state, "quit-" + self.instance), "w").close()
            try:
                self.code = self.proc.wait(20)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.code = "killed"
            end = time.time() + 5
            while any(x.alive() for x in tree) and time.time() < end:
                time.sleep(0.1)
            for x in tree:
                if x.alive() and x.name.lower() in ("code.exe", "main.exe", "lldb-dap.exe", "lldb-server.exe", "python.exe"):
                    kill(x)
                x.close()
        return self.code


def kill(tracked):
    # The open handle keeps the PID from being reused, so /PID names exactly this process.
    subprocess.run(["taskkill", "/F", "/PID", str(tracked.pid)], capture_output=True)


def outputs(owner):
    return {n: [x["head"].replace("\r\n", "|") for x in g] for n, g in owner.report().items()}


def claim(ctx):
    valid = ctx.publish("run")
    others = {"stale": ctx.publish("run", hold_lock=False), "protocol 2": ctx.publish("run", protocol=2),
              "cmd.exe": ctx.publish("run", program_path=r"C:\Windows\System32\cmd.exe"),
              "other workspace": ctx.publish("run", workspace=os.path.join(ctx.root, "elsewhere"))}
    eds = [Editor(ctx, "i1"), Editor(ctx, "i2")]  # the requests exist before either window activates
    ctx.wait(valid[1], "session-terminated", 90)
    late = ctx.publish("run")
    ctx.wait(late[1], "session-terminated", 40)
    time.sleep(1)
    names = {valid[0]: "valid", late[0]: "late", **{v[0]: k for k, v in others.items()}}
    res = {"decisions": {e.instance: {names[k]: v for k, v in e.result().get("decisions", {}).items()} for e in eds},
           "valid": ctx.brief(valid[1]), "output": outputs(valid[2]), "terminals": [e.result().get("terminals") for e in eds]}
    res["quit"] = [e.quit() for e in eds]
    return res


def simple(ctx, mode, **kw):
    sid, sdir, owner = ctx.publish(mode, bp=24, **kw)
    ed = Editor(ctx)
    ended = ctx.wait(sdir, "session-terminated", 90)
    time.sleep(1)
    r = ed.result()
    left = [x.name for x in ed.tree() if x.name.lower() in DEBUG_NAMES]
    res = {"ended": ended, "record": r.get("record"), "terminals": r.get("terminals"), "factory": r.get("factory"),
           "trackers": r.get("trackers"), "resolveCalls": r.get("resolveCalls"),
           "session_events": [x for x in r.get("steps", []) if x.startswith(("start", "terminate", "mode error"))],
           "status": ctx.brief(sdir), "left": left, "outputs": outputs(owner), "owner": owner.log}
    res["quit"] = ed.quit()
    return res


def cancel(ctx):
    sid, sdir, owner = ctx.publish("cancel", "w3_spawn.cpp", args=["parent"])
    ed = Editor(ctx)
    res = {"ended": ctx.wait(sdir, "session-terminated", 60)}
    time.sleep(2)
    res.update(status=ctx.brief(sdir), generations=sorted(os.listdir(owner.gen_dir)),
               left=[x.name for x in ed.tree() if x.name.lower() in DEBUG_NAMES],
               adapter_lock_free=lock_free(os.path.join(sdir, "adapter-1.lock")))
    res["quit"] = ed.quit()
    return res


def hold_and_end(ctx, how):
    sid, sdir, owner = ctx.publish("hold", "w3_spawn.cpp", bp="spawned", args=["parent"], owner_process=True)
    ed = Editor(ctx)
    res = {"stopped": ctx.wait(sdir, "variables-expanded", 90)}
    time.sleep(1)
    tree = ed.tree()
    rows = {pid: ppid for pid, ppid, _ in env.process_table()}
    adapter = next(x for x in tree if x.name.lower() == "lldb-dap.exe")
    host = next(x for x in tree if x.pid == rows[adapter.pid])
    debug = env.descendants(host.pid)
    res["before"], res["host"] = sorted(x.name for x in debug), host.name
    t = time.monotonic()
    if how == "stop":
        open(os.path.join(sdir, "control-stop"), "w").close()
    elif how == "kill_adapter":
        kill(adapter)
    elif how == "kill_host":
        kill(host)
    elif how == "kill_exthost":
        kill(next(x for x in tree if x.pid == rows[host.pid]))
    elif how == "kill_main":
        ed.proc.kill()
    elif how == "owner_killed":
        owner.kill()
    while any(x.alive() for x in [*debug, host]) and time.monotonic() - t < 8:
        time.sleep(0.01)
    res["gone_ms"] = round((time.monotonic() - t) * 1000)
    res["left"] = [x.name for x in [*debug, host] if x.alive()]
    res["adapter_lock_free"] = lock_free(os.path.join(sdir, "adapter-1.lock"))
    time.sleep(1.5)
    res["status_tail"] = ctx.brief(sdir)[-5:]
    try:
        os.remove(os.path.join(sdir, "main.exe"))
        res["delete_program"] = "deleted"
    except OSError as e:
        res["delete_program"] = "kept (winerror %s)" % e.winerror
    res["quit"] = ed.quit()
    owner.kill()
    return res


PROBE = ("(() => { const t = (s) => [...document.querySelectorAll(s)].map(e => e.textContent.trim()).filter(Boolean);"
         " const n = (s) => document.querySelectorAll(s).length;"
         " return {variables: t('.debug-variables .monaco-list-row').slice(0, 70), callstack: t('.debug-call-stack .monaco-list-row'),"
         " exception: t('.exception-widget .title, .exception-widget .description'), breakpoint: n('.codicon-debug-breakpoint'),"
         " unverified: n('.codicon-debug-breakpoint-unverified'), arrow: n('.codicon-debug-stackframe'),"
         " terminals: t('.terminal-tabs-entry, .single-terminal-tab')} })()")


def picture(ctx, name, *clicks):
    shot = os.path.join(ctx.root, name + ".png")
    t = time.monotonic()
    r = subprocess.run([NODE, os.path.join(env.HERE, "m_cdp.js"), str(PORT), shot, PROBE, *clicks], capture_output=True, encoding="utf-8", timeout=90)
    return {"picture": shot, "s": round(time.monotonic() - t, 1), "dom": json.loads(r.stdout) if r.stdout.strip() else None, "errors": r.stderr.strip()[:300]}


def screen(ctx, bp="all", clicks=("v =", "dp =", "m =", "um ="), summaries=False):
    sid, sdir, owner = ctx.publish("hold", "m_locals.cpp", bp=bp, summaries=summaries)
    ed = Editor(ctx, cdp=True)
    res = {"stopped": ctx.wait(sdir, "variables-expanded", 90)}
    time.sleep(3)
    res["collapsed"] = picture(ctx, "screen-%s" % bp)
    args = ["--header", "Watch", "--header", "Breakpoints", "--header", "Call Stack"]
    for c in clicks:
        args += ["--click", c]
    res["expanded"] = picture(ctx, "screen-%s-expanded" % bp, *args)
    res["terminals"] = ed.result().get("terminals")
    if bp == "entry":  # is the session still usable after the expansions?
        t = time.monotonic()
        open(os.path.join(sdir, "control-stop"), "w").close()
        res["stop_ended"], res["stop_s"] = ctx.wait(sdir, "session-terminated", 20), round(time.monotonic() - t, 1)
    res["quit"] = ed.quit()
    return res


def screen_pause(ctx):
    sid, sdir, owner = ctx.publish("hold", "spin.cpp")
    ed = Editor(ctx, cdp=True)
    ctx.wait(sdir, "process", 90)
    time.sleep(2)
    open(os.path.join(sdir, "control-pause"), "w").close()
    res = {"stopped": ctx.wait(sdir, "stopped", 20)}
    time.sleep(3)
    res["screen"] = picture(ctx, "screen-pause")
    res["quit"] = ed.quit()
    return res


SCENARIOS = {
    "claim": claim,
    "steps": lambda c: simple(c, "steps"),
    "restart": lambda c: simple(c, "restart"),
    "restart_refuse": lambda c: simple(c, "restart", policy="refuse"),
    "restart_silent": lambda c: simple(c, "restart", fault="silent"),
    "cancel": cancel,
    "screen": screen,
    "screen_summaries": lambda c: screen(c, clicks=("m =", "um =", "pq ="), summaries=True),
    "screen_garbage": lambda c: screen(c, "entry", ("um =", "m =")),
    "screen_pause": screen_pause,
}
for _how in ("stop", "kill_adapter", "kill_host", "kill_exthost", "kill_main", "owner_killed"):
    SCENARIOS[_how] = (lambda h: lambda c: hold_and_end(c, h))(_how)


def main():
    env.utf8_stdout()
    job = env.guard_self()  # noqa: F841 - closes with this process
    work, version = env.outside_repo(sys.argv[1]), sys.argv[2]
    for name in sys.argv[3:]:
        ctx = Ctx(work, version)
        try:
            out = SCENARIOS[name](ctx)
        except Exception as e:  # noqa: BLE001
            import traceback
            out = {"error": repr(e), "trace": traceback.format_exc()[-800:]}
        finally:
            ctx.close()
        print(json.dumps({"lldb": version, name: out}, ensure_ascii=False, indent=1), flush=True)


if __name__ == "__main__":
    main()
