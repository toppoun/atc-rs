"""DBG0-M (macOS): drive isolated VS Code instances with vscode-ext-m and Apple lldb-dap.

Usage: python3 -I -B m_vscode.py <work_root> <scenario> [...]
scenarios: claim steps restart restart_refuse restart_stop restart_recreate cancel stop kill_exthost_host kill_exthost_direct
           kill_main owner_gone owner_gone_host screen
<work_root> must be outside the repository; profiles, binaries and screenshots are written there.
This script plays the owner (atc-rs stand-in): it creates each session (m_owner.Owner: 0700 dir,
owner.lock, input snapshot, generation arming, FIFO readers), builds the debug binary into the
session directory and publishes request.json without replacing an existing one. Each VS Code
instance gets its own --user-data-dir and --extensions-dir; the user's own VS Code is never used.
Processes are signalled only when they descend from a VS Code instance started here or carry
this run's tag, and only after their start time matches the earlier snapshot (no PID reuse).
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_env import CODE, CPP, HERE, LLDB_DAP, POC, build, outside_repo  # noqa: E402
from m_locals import markers  # noqa: E402
from m_owner import Owner  # noqa: E402

EXT = os.path.join(POC, "vscode-ext-m")
WS_NAME = os.environ.get("ATC_DBGM_WS_NAME", "ws 作業")  # Japanese and a space on purpose
POC_BP = 24  # m_poc.cpp: sum = add(sum, a[i]);


def ps_rows():
    out = subprocess.run(["ps", "-axww", "-o", "pid=,ppid=,pgid=,stat=,lstart=,command="], capture_output=True, text=True).stdout
    rows = []
    for line in out.splitlines():
        p = line.split(None, 9)
        if len(p) < 10:
            continue
        rows.append({"pid": int(p[0]), "ppid": int(p[1]), "pgid": int(p[2]), "stat": p[3], "start": " ".join(p[4:9]), "cmd": p[9]})
    return rows


def descendants(root, rows=None):
    rows = rows or ps_rows()
    kids, out, todo = {}, [], [root]
    for r in rows:
        kids.setdefault(r["ppid"], []).append(r)
    while todo:
        for r in kids.get(todo.pop(), []):
            out.append(r)
            todo.append(r["pid"])
    return out


def short(r):
    name = os.path.basename(r["cmd"].split(" --")[0].split(" -I ")[0])
    for key in ("m_adapter_host.py", "m_group_guard.py", "lldb-dap", "debugserver", "Code Helper (Plugin)", "Code Helper (Renderer)", "Code Helper (GPU)", "Code Helper"):
        if key in r["cmd"]:
            name = key
            break
    return {"pid": r["pid"], "ppid": r["ppid"], "pgid": r["pgid"], "stat": r["stat"], "name": name[:60]}


def still_alive(snapshot):
    """Rows of `snapshot` that still run as the same process (pid and start time match, not zombies)."""
    now = {(r["pid"], r["start"]): r for r in ps_rows()}
    return [now[(r["pid"], r["start"])] for r in snapshot if (r["pid"], r["start"]) in now and "Z" not in now[(r["pid"], r["start"])]["stat"]]


def kill_rows(rows):
    for r in still_alive(rows):
        try:
            os.kill(r["pid"], signal.SIGKILL)
        except ProcessLookupError:
            pass


class Ctx:
    def __init__(self, work):
        self.root = os.path.join(work, "vsc")
        shutil.rmtree(self.root, ignore_errors=True)
        self.ws = os.path.join(self.root, WS_NAME)
        self.state = os.path.join(self.root, "state")
        os.makedirs(self.ws)
        os.makedirs(os.path.join(self.state, "sessions"), mode=0o700)
        os.chmod(self.state, 0o700)
        for name in ("m_poc.cpp", "m_spawn.cpp", "m_locals.cpp"):
            shutil.copyfile(os.path.join(CPP, name), os.path.join(self.ws, name))
        with open(os.path.join(self.ws, "in.txt"), "wb") as f:
            f.write(b"5\n3 1 4 1 5\n")
        self.owners = []
        self.editors = []
        self.tag = "vsc-" + uuid.uuid4().hex[:8]

    def publish(self, mode, source="m_poc.cpp", args=(), hold_lock=True, protocol=1, workspace=None,
                program_path=None, extra=None, allow_restart=True, guard=True, alias=False):
        sid = "s-" + uuid.uuid4().hex[:8]
        sdir = os.path.join(self.state, "sessions", sid)
        owner = Owner(sdir, os.path.join(self.ws, "in.txt"), cwd=self.ws, args=args, allow_restart=allow_restart, guard=guard)
        self.owners.append(owner)
        program = os.path.join(sdir, "main")  # debug binary and its dSYM stay in the session directory
        r = build(os.path.join(self.ws, source), program, self.ws)
        if r.returncode:
            raise RuntimeError(r.stderr)
        if not hold_lock:
            owner.kill_lock()
        if alias:  # a symlink inside the session directory that points at the real binary
            program_path = os.path.join(sdir, "alias")
            os.symlink(program, program_path)
        req = {"protocol": protocol, "sessionId": sid, "workspaceRoot": workspace or self.ws, "program": program_path or program,
               "cwd": self.ws, "poc": {"mode": mode, **(extra or {})}}
        tmp = os.path.join(sdir, "request.json.tmp")
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(req, f, ensure_ascii=False)
        os.link(tmp, os.path.join(sdir, "request.json"))  # no-clobber publish: EEXIST if a request exists
        os.unlink(tmp)
        return sid, sdir, owner

    def statuses(self, sdir):
        d = os.path.join(sdir, "status")
        out = []
        for name in sorted(os.listdir(d)) if os.path.isdir(d) else []:
            if name.endswith(".json"):
                with open(os.path.join(d, name), encoding="utf-8") as f:
                    out.append(json.load(f))
        return out

    def wait_status(self, sdir, event, timeout=40, count=1):
        end = time.time() + timeout
        while time.time() < end:
            if sum(1 for s in self.statuses(sdir) if s["event"] == event) >= count:
                return True
            time.sleep(0.1)
        return False

    def brief(self, sdir):
        keep = ("launchSeq", "pid", "exitCode", "reason", "ok", "success", "message", "code", "signal", "terminateDebuggee", "supportsRestartRequest")
        return [[s["instance"], s["event"]] + [f"{k}={s[k]}" for k in keep if s.get(k) is not None] for s in self.statuses(sdir)]

    def tagged(self):
        return [r for r in ps_rows() if self.tag in r["cmd"] or self.state in r["cmd"]]

    def close(self):
        for e in self.editors:
            e.quit()
        res = []
        for o in self.owners:
            try:
                res.append(o.close())
            except OSError as exc:
                res.append({"error": repr(exc)})
        kill_rows(self.tagged())
        return res


class Editor:
    def __init__(self, ctx, instance, cdp_port=None):
        self.ctx, self.instance, self.cdp_port = ctx, instance, cdp_port
        base = os.path.join(ctx.root, "p-" + instance)
        self.user = os.path.join(base, "u")
        self.exts = os.path.join(base, "e")
        os.makedirs(os.path.join(self.user, "User"), exist_ok=True)
        os.makedirs(self.exts, exist_ok=True)
        with open(os.path.join(self.user, "User", "settings.json"), "w") as f:
            json.dump({"security.workspace.trust.enabled": False, "telemetry.telemetryLevel": "off", "update.mode": "none",
                       "extensions.autoCheckUpdates": False, "extensions.ignoreRecommendations": True,
                       "workbench.startupEditor": "none", "window.restoreWindows": "none", "chat.disableAIFeatures": True}, f)
        env = dict(os.environ)
        env.update({"ATC_M_STATE": ctx.state, "ATC_M_INSTANCE": instance, "ATC_M_LLDB_DAP": LLDB_DAP, "ATC_M_PY": sys.executable,
                    "ATC_M_HOST_SCRIPT": os.path.join(HERE, "m_adapter_host.py"), "ATC_M_GEN_SCRIPT": os.path.join(HERE, "m_lldb_gen.py")})
        cmd = [CODE, "--user-data-dir", self.user, "--extensions-dir", self.exts, "--extensionDevelopmentPath", EXT,
               "--new-window", "--disable-workspace-trust", "--skip-welcome", "--skip-release-notes"]
        if cdp_port:
            cmd.append("--remote-debugging-port=%d" % cdp_port)
        self.log = open(os.path.join(base, "code.log"), "wb")
        self.proc = subprocess.Popen(cmd + [ctx.ws], env=env, stdout=self.log, stderr=subprocess.STDOUT)
        self.quit_result = None
        ctx.editors.append(self)

    def result(self):
        p = os.path.join(self.ctx.state, "results", self.instance + ".json")
        for _ in range(10):
            try:
                with open(p, encoding="utf-8") as f:
                    return json.load(f)
            except (OSError, ValueError):
                time.sleep(0.2)
        return None

    def tree(self):
        return descendants(self.proc.pid)

    def quit(self):
        if self.quit_result is not None:
            return self.quit_result
        snap = self.tree()
        open(os.path.join(self.ctx.state, "quit-" + self.instance), "w").close()
        try:
            self.quit_result = self.proc.wait(20)
        except subprocess.TimeoutExpired:
            kill_rows(snap)
            self.proc.kill()
            self.proc.wait(5)
            self.quit_result = "killed"
        kill_rows(snap)  # helpers left behind by a killed instance
        return self.quit_result


def debug_procs(ctx, editor_tree):
    rows = ps_rows()
    adapters = [r for r in rows if ("lldb-dap" in r["cmd"] and r["ppid"] in {e["pid"] for e in editor_tree}) or "m_adapter_host.py" in r["cmd"] and ctx.state in r["cmd"]]
    ids = {r["pid"] for r in adapters}
    adapters += [r for r in rows if "lldb-dap" in r["cmd"] and r["ppid"] in ids]
    ids = {r["pid"] for r in adapters}
    servers = [r for r in rows if "debugserver" in r["cmd"] and r["ppid"] in ids]
    return adapters + servers + [r for r in ctx.tagged() if r["pid"] not in ids]


def gen_outputs(owner_result):
    return {n: {k: {"total": v["total"], "dropped": v["dropped"], "events": v["events"], "head": v["head"][:120]} for k, v in g.items()}
            for n, g in (owner_result.get("generations") or {}).items() if g}


# ---------------------------------------------------------------- scenarios

def s_claim(ctx):
    valid = ctx.publish("run")
    stale = ctx.publish("run", hold_lock=False)
    badver = ctx.publish("run", protocol=2)
    outside = ctx.publish("run", program_path="/bin/sh")
    otherws = ctx.publish("run", workspace=os.path.join(ctx.root, "elsewhere"))
    link = ctx.publish("run")
    os.symlink("/bin/sh", os.path.join(link[1], "linked"))
    with open(os.path.join(link[1], "request.json"), encoding="utf-8") as f:
        dup = f.read()
    try:  # a second publish on the same session must not replace the first request
        tmp = os.path.join(link[1], "request.json.tmp2")
        with open(tmp, "w") as f:
            f.write(dup.replace(os.path.join(link[1], "main"), os.path.join(link[1], "linked")))
        os.link(tmp, os.path.join(link[1], "request.json"))
        republish = "replaced"
    except FileExistsError:
        republish = "refused (EEXIST)"
        os.unlink(tmp)
    # requests exist before either window activates; two more are published while they run
    editors = [Editor(ctx, "i1"), Editor(ctx, "i2")]
    ctx.wait_status(valid[1], "session-terminated", 90)
    late = ctx.publish("run")
    late_alias = ctx.publish("run", alias=True)
    ctx.wait_status(late[1], "session-terminated", 40)
    time.sleep(2)
    ids = {"valid": valid[0], "second": link[0], "stale": stale[0], "badver": badver[0], "outside": outside[0], "otherws": otherws[0],
           "late": late[0], "late_symlink": late_alias[0]}
    res = {"ids": ids, "republish": republish,
           "decisions": {e.instance: (e.result() or {}).get("decisions") for e in editors},
           "claim_file": open(os.path.join(valid[1], "claim")).read() if os.path.exists(os.path.join(valid[1], "claim")) else None,
           "claims": {k: os.path.exists(os.path.join(ctx.state, "sessions", v, "claim")) for k, v in ids.items()},
           "valid_status": ctx.brief(valid[1]), "late_status": ctx.brief(late[1]),
           "terminals": {e.instance: (e.result() or {}).get("terminals") for e in editors}}
    res["quit"] = [e.quit() for e in editors]
    res["valid_output"] = gen_outputs(valid[2].close())
    return res


def s_steps(ctx):
    sid, sdir, owner = ctx.publish("steps", extra={"breakpoint": {"source": os.path.join(ctx.ws, "m_poc.cpp"), "line": POC_BP}})
    ed = Editor(ctx, "i1")
    ctx.wait_status(sdir, "session-terminated", 90)
    time.sleep(1)
    r = ed.result() or {}
    res = {k: r.get(k) for k in ("stepRecord", "locals", "aPartial", "terminals", "resolveCalls")}
    res["status"] = ctx.brief(sdir)
    res["quit"] = ed.quit()
    res["outputs"] = gen_outputs(owner.close())
    return res


def s_restart(ctx, allow=True, policy="adapter"):
    sid, sdir, owner = ctx.publish("restart", allow_restart=allow,
                                   extra={"restartPolicy": policy, "breakpoint": {"source": os.path.join(ctx.ws, "m_poc.cpp"), "line": POC_BP}})
    ed = Editor(ctx, "i1")
    if allow or policy == "stop":
        # case B ends the first adapter's session before the second adapter starts
        ctx.wait_status(sdir, "session-terminated", 90, count=2 if policy == "recreate" else 1)
    else:
        ctx.wait_status(sdir, "response-restart", 90)
        time.sleep(4)
        before = ed.result() or {}
        res_mid = {"terminated_before_stop": any("onDidTerminateDebugSession" in s for s in before.get("steps", [])),
                   "debug_procs": [short(r) for r in debug_procs(ctx, ed.tree())]}
        open(os.path.join(sdir, "control-stop"), "w").close()
        ctx.wait_status(sdir, "session-terminated", 30)
    time.sleep(1)
    r = ed.result() or {}
    res = {"resolveCalls": r.get("resolveCalls"), "factory": r.get("factory"), "trackers": r.get("trackers"),
           "sessionEvents": [s.split(" ", 1)[1] for s in r.get("steps", []) if "DebugSession" in s or "descriptor" in s],
           "status": ctx.brief(sdir)}
    if not allow and policy != "stop":
        res["mid"] = res_mid
    res["quit"] = ed.quit()
    oc = owner.close()
    res["owner_log"] = oc["log"]
    res["started"] = oc["started"]
    res["outputs"] = gen_outputs(oc)
    return res


def s_cancel(ctx):
    sid, sdir, owner = ctx.publish("cancel", source="m_spawn.cpp", args=["parent", "keep", ctx.tag])
    ed = Editor(ctx, "i1")
    ctx.wait_status(sdir, "session-terminated", 60)
    time.sleep(2.5)
    res = {"status": ctx.brief(sdir), "gen_dir": sorted(os.listdir(os.path.join(sdir, "gen"))),
           "left": [short(r) for r in ctx.tagged()], "debug_procs": [short(r) for r in debug_procs(ctx, ed.tree())]}
    res["quit"] = ed.quit()
    res["owner_log"] = owner.close()["log"]
    return res


def s_hold_and_end(ctx, how, host):
    """Stop at BP:spawned (child and leaf running), then end the session in the way `how` names."""
    bp = markers(os.path.join(CPP, "m_spawn.cpp"))["spawned"]
    sid, sdir, owner = ctx.publish("hold", source="m_spawn.cpp", args=["parent", "keep", ctx.tag],
                                   extra={"adapterHost": host, "breakpoint": {"source": os.path.join(ctx.ws, "m_spawn.cpp"), "line": bp}})
    ed = Editor(ctx, "i1")
    stopped = ctx.wait_status(sdir, "stopped", 90)
    time.sleep(1.5)
    etree = ed.tree()
    before = debug_procs(ctx, etree)
    res = {"stopped": stopped, "before": [short(r) for r in before]}
    adapter_parents = {r["ppid"] for r in before if "lldb-dap" in r["cmd"] or "m_adapter_host.py" in r["cmd"]}
    if how == "stop":
        open(os.path.join(sdir, "control-stop"), "w").close()
    elif how == "exthost":
        victims = [r for r in etree if r["pid"] in adapter_parents and "Code Helper" in r["cmd"]]
        res["victim"] = [short(r) for r in victims]
        kill_rows(victims)  # the extension host process only, not its tree
    elif how == "main":
        res["victim"] = [{"pid": ed.proc.pid, "name": "Code (main)"}]
        os.kill(ed.proc.pid, signal.SIGKILL)
    elif how == "owner":
        owner.kill_lock()  # what the kernel does to the flock when the owner dies
        res["owner_lock_released"] = True
    time.sleep(4)
    after = still_alive(before)
    res["after"] = [short(r) for r in after]
    res["code_processes_left"] = len(still_alive(etree))
    res["status_tail"] = ctx.brief(sdir)[-6:]
    try:
        os.unlink(os.path.join(sdir, "main"))  # succeeds on Unix even while the program runs
        res["unlink_program"] = "unlinked (no evidence of exit)"
    except OSError as e:
        res["unlink_program"] = repr(e)
    res["quit"] = ed.quit()
    res["owner_log"] = owner.close()["log"]
    res["left_after_quit"] = [short(r) for r in still_alive(before)]
    res["code_left_after_quit"] = len(still_alive(etree))
    kill_rows(before + etree)  # clean up whatever this scenario could not reap
    return res


def s_screen(ctx):
    bp = markers(os.path.join(CPP, "m_locals.cpp"))["all"]
    sid, sdir, owner = ctx.publish("hold", source="m_locals.cpp", extra={"breakpoint": {"source": os.path.join(ctx.ws, "m_locals.cpp"), "line": bp}})
    port = int(os.environ.get("ATC_DBGM_CDP_PORT", "9339"))
    ed = Editor(ctx, "i1", cdp_port=port)
    stopped = ctx.wait_status(sdir, "variables-expanded", 90)
    time.sleep(3)
    shot = os.path.join(ctx.root, "screen-locals.png")
    probe = ("(() => { const t = (s) => [...document.querySelectorAll(s)].map(e => e.textContent.trim()).filter(Boolean);"
             " return {variables: t('.debug-variables .monaco-list-row').slice(0, 60), callstack: t('.debug-call-stack .monaco-list-row'),"
             " breakpointGlyphs: document.querySelectorAll('.codicon-debug-breakpoint').length,"
             " stackframeGlyphs: document.querySelectorAll('.codicon-debug-stackframe').length,"
             " terminalTabs: t('.terminal-tabs-entry, .single-terminal-tab'), panelTitle: t('.panel .composite.title .action-label.checked, .panel .action-item.checked') } })()")
    r = subprocess.run(["node", os.path.join(HERE, "m_cdp.js"), str(port), shot, probe], capture_output=True, text=True, timeout=30)
    res = {"stopped": stopped, "screenshot": shot if r.returncode == 0 else None, "dom": r.stdout.strip(), "cdp_error": r.stderr.strip()[:300],
           "terminals": (ed.result() or {}).get("terminals")}
    # expand STL containers through the UI (mouse clicks on the rows), then take a second picture
    shot2 = os.path.join(ctx.root, "screen-stl.png")
    clicks = ["--header", "Watch", "--header", "Breakpoints", "--header", "Call Stack"]
    for prefix in ("v =", "dp =", "m =", "um ="):
        clicks += ["--click", prefix]
    r2 = subprocess.run(["node", os.path.join(HERE, "m_cdp.js"), str(port), shot2, probe] + clicks, capture_output=True, text=True, timeout=60)
    res["dom_expanded"] = r2.stdout.strip()
    res["screenshot_stl"] = shot2 if r2.returncode == 0 else None
    res["cdp_error2"] = r2.stderr.strip()[:300]
    hold = float(os.environ.get("ATC_DBGM_HOLD", "0"))
    if hold:
        print("STOPPED; holding %ss" % hold, file=sys.stderr, flush=True)
        time.sleep(hold)
    res["quit"] = ed.quit()
    owner.close()
    return res


SCENARIOS = {
    "claim": s_claim,
    "steps": s_steps,
    "restart": s_restart,
    "restart_refuse": lambda c: s_restart(c, allow=False),
    "restart_stop": lambda c: s_restart(c, allow=False, policy="stop"),
    "restart_recreate": lambda c: s_restart(c, policy="recreate"),
    "cancel": s_cancel,
    "stop": lambda c: s_hold_and_end(c, "stop", False),
    "kill_exthost_direct": lambda c: s_hold_and_end(c, "exthost", False),
    "kill_exthost_host": lambda c: s_hold_and_end(c, "exthost", True),
    "kill_main": lambda c: s_hold_and_end(c, "main", True),
    "owner_gone": lambda c: s_hold_and_end(c, "owner", False),
    "owner_gone_host": lambda c: s_hold_and_end(c, "owner", True),
    "screen": s_screen,
}


def main():
    work = outside_repo(sys.argv[1])
    out = {}
    for name in sys.argv[2:]:
        ctx = Ctx(work)
        try:
            out[name] = SCENARIOS[name](ctx)
        except Exception as e:  # noqa: BLE001
            import traceback
            out[name] = {"error": repr(e), "trace": traceback.format_exc()[-800:]}
        finally:
            ctx.close()
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
