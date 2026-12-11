"""DBG0-W2: drive isolated VS Code instances with vscode-ext-w2 (Windows only).

Usage: python -I -B w2_vscode.py <work_root> <scenario> [...]
scenarios: claim restart cancel kill_exthost_host kill_exthost_direct kill_main hold_locals_baseline hold_locals_safe
<work_root> must be outside the repository; profiles, logs and binaries are written there.
This script plays the owner (atc-rs stand-in): it publishes requests, holds owner.lock,
arms generations and reads the output pipes. It only terminates processes it can tie to its
own VS Code profile directory or to executables it copied into <work_root>.
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from poc_env import CODE, GDB, GXX  # noqa: E402
from w2_pipe_server import PipeReader  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
POC = os.path.normpath(os.path.join(HERE, ".."))
EXT = os.path.join(POC, "vscode-ext-w2")
REPO = os.path.normpath(os.path.join(POC, "..", "..", "..", ".."))
k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]


def proc_table():
    ps = (
        "Get-CimInstance Win32_Process | Where-Object { $_.Name -in @('Code.exe','gdb.exe','python.exe','main.exe','w2_grandchild.exe') } "
        "| Select-Object Name,ProcessId,ParentProcessId,CommandLine | ConvertTo-Json -Depth 2"
    )
    out = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True, encoding="utf-8").stdout
    rows = json.loads(out) if out.strip() else []
    return rows if isinstance(rows, list) else [rows]


class Owner:
    def __init__(self, work):
        self.work = work
        self.ws = os.path.join(work, "vscw2", "ws")
        self.state = os.path.join(work, "vscw2", "state")
        self.locks = []
        self.readers = {}
        self.stop = threading.Event()

    def setup(self):
        root = os.path.join(self.work, "vscw2")
        shutil.rmtree(root, ignore_errors=True)
        os.makedirs(self.ws)
        os.makedirs(os.path.join(self.state, "sessions"))
        for name in ("poc.cpp", "w2_locals.cpp", "w2_spawnchild.cpp"):
            shutil.copyfile(os.path.join(POC, "cpp", name), os.path.join(self.ws, name))
            subprocess.run([GXX, "-std=c++23", "-g", "-O0", name, "-o", name.replace(".cpp", ".exe")], cwd=self.ws, check=True, capture_output=True)
        subprocess.run([GXX, "-std=c++23", "-O0", os.path.join(POC, "cpp", "spin.cpp"), "-o", "w2_grandchild.exe"], cwd=self.ws, check=True, capture_output=True)
        with open(os.path.join(self.ws, "in.txt"), "wb") as f:
            f.write(b"5\n3 1 4 1 5\n")

    def publish(self, mode, program="poc.exe", hold_lock=True, protocol=1, workspace=None, program_path=None, extra=None):
        sid = "s-" + uuid.uuid4().hex[:8]
        sdir = os.path.join(self.state, "sessions", sid)
        os.makedirs(sdir)
        exe = os.path.join(sdir, "main.exe")
        shutil.copyfile(os.path.join(self.ws, program), exe)
        shutil.copyfile(os.path.join(self.ws, "in.txt"), os.path.join(sdir, "input.bin"))
        if hold_lock:
            lock = k32.CreateFileW(os.path.join(sdir, "owner.lock"), 0x40000000, 0, None, 4, 0x80, None)
            self.locks.append(lock)
        tag = uuid.uuid4().hex[:16]
        req = {
            "protocol": protocol,
            "sessionId": sid,
            "workspaceRoot": workspace or self.ws,
            "program": program_path or exe,
            "stdin": os.path.join(sdir, "input.bin"),
            "stdout": r"\\.\pipe\atc-dbg-%s-out" % tag,
            "stderr": r"\\.\pipe\atc-dbg-%s-err" % tag,
            "poc": {"mode": mode, **(extra or {})},
        }
        if program == "w2_spawnchild.exe":
            child = os.path.join(sdir, "w2_grandchild.exe")
            shutil.copyfile(os.path.join(self.ws, "w2_grandchild.exe"), child)
            req["programArgs"] = child
        tmp = os.path.join(sdir, "request.json.tmp")
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(req, f)
        os.rename(tmp, os.path.join(sdir, "request.json"))  # atomic, never replaces an existing request
        threading.Thread(target=self._arm_loop, args=(sdir, req), daemon=True).start()
        return sid, sdir, req

    def _arm_loop(self, sdir, req):
        gen_dir = os.path.join(sdir, "gen")
        armed = 0
        while not self.stop.is_set():
            nxt = armed + 1
            if os.path.exists(os.path.join(gen_dir, "%d.request" % nxt)):
                for r in self.readers.get(sdir, []):  # close the previous generation first
                    r.close()
                self.readers[sdir] = [PipeReader(req["stdout"], 8 << 20), PipeReader(req["stderr"], 8 << 20)]
                self.readers.setdefault(sdir + "#history", []).append((nxt, self.readers[sdir]))
                with open(os.path.join(gen_dir, "%d.ready" % nxt), "w") as f:
                    f.write("armed")
                armed = nxt
            time.sleep(0.05)

    def statuses(self, sdir):
        d = os.path.join(sdir, "status")
        if not os.path.isdir(d):
            return []
        out = []
        for name in sorted(os.listdir(d)):
            if name.endswith(".json"):
                with open(os.path.join(d, name), encoding="utf-8") as f:
                    out.append(json.load(f))
        return out

    def wait_status(self, sdir, event, timeout=30, count=1):
        end = time.time() + timeout
        while time.time() < end:
            if sum(1 for s in self.statuses(sdir) if s["event"] == event) >= count:
                return True
            time.sleep(0.1)
        return False

    def outputs(self, sdir):
        return [{"gen": gen, "stdout": bytes(rs[0].retained).decode(errors="replace"), "stderr_lines": bytes(rs[1].retained).count(b"\n"),
                 "stdout_client_pid": rs[0].client_pid} for gen, rs in self.readers.get(sdir + "#history", [])]

    def close(self):
        self.stop.set()
        for key, value in list(self.readers.items()):
            if not key.endswith("#history"):
                for r in value:
                    r.close()
        for lock in self.locks:
            k32.CloseHandle(lock)


class Editor:
    def __init__(self, owner, instance):
        self.owner = owner
        self.instance = instance
        base = os.path.join(owner.work, "vscw2", "profile-" + instance)
        self.user = os.path.join(base, "user-data")
        self.exts = os.path.join(base, "extensions")
        os.makedirs(os.path.join(self.user, "User"), exist_ok=True)
        os.makedirs(self.exts, exist_ok=True)
        with open(os.path.join(self.user, "User", "settings.json"), "w") as f:
            json.dump({"security.workspace.trust.enabled": False, "telemetry.telemetryLevel": "off", "update.mode": "none",
                       "extensions.autoCheckUpdates": False, "workbench.startupEditor": "none",
                       # Keeps the first-run sign-in dialog from covering the window in screenshots.
                       "chat.disableAIFeatures": True}, f)
        env = dict(os.environ)
        env.update({"ATC_W2_STATE": owner.state, "ATC_W2_INSTANCE": instance, "ATC_DBG0_GDB": GDB, "ATC_W2_PY": sys.executable,
                    "ATC_W2_HOST_SCRIPT": os.path.join(HERE, "w2_adapter_host.py"), "ATC_W2_SAFE_PRINTERS": os.path.join(HERE, "w2_safe_printers.py")})
        self.proc = subprocess.Popen([CODE, "--user-data-dir", self.user, "--extensions-dir", self.exts, "--extensionDevelopmentPath", EXT,
                                      "--new-window", "--disable-workspace-trust", owner.ws], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def result(self):
        p = os.path.join(self.owner.state, "results", self.instance + ".json")
        return json.load(open(p, encoding="utf-8")) if os.path.exists(p) else None

    def own_code_processes(self, table=None):
        table = table or proc_table()
        return [r for r in table if r["Name"] == "Code.exe" and self.user.lower() in (r.get("CommandLine") or "").lower()]

    def quit(self):
        open(os.path.join(self.owner.state, "quit-" + self.instance), "w").close()
        try:
            return self.proc.wait(20)
        except subprocess.TimeoutExpired:
            for r in self.own_code_processes():
                subprocess.run(["taskkill", "/F", "/PID", str(r["ProcessId"])], capture_output=True)
            return "killed"


def descendants_summary(owner):
    table = proc_table()
    return {
        "gdb": sum(1 for r in table if r["Name"] == "gdb.exe"),
        "adapter_host": sum(1 for r in table if r["Name"] == "python.exe" and "w2_adapter_host.py" in (r.get("CommandLine") or "")),
        "debuggee(main.exe)": sum(1 for r in table if r["Name"] == "main.exe"),
        "grandchild": sum(1 for r in table if r["Name"] == "w2_grandchild.exe"),
    }


def kill_grandchildren(owner):
    for r in proc_table():
        if r["Name"] == "w2_grandchild.exe" and owner.state.lower() in (r.get("CommandLine") or "").lower():
            subprocess.run(["taskkill", "/F", "/PID", str(r["ProcessId"])], capture_output=True)


def s_claim(owner):
    valid = owner.publish("run")
    stale = owner.publish("run", hold_lock=False)
    badver = owner.publish("run", protocol=2)
    malicious = owner.publish("run", program_path=r"C:\Windows\System32\cmd.exe")
    otherws = owner.publish("run", workspace=os.path.join(owner.work, "elsewhere"))
    editors = [Editor(owner, "i1"), Editor(owner, "i2")]  # requests exist before either window activates
    owner.wait_status(valid[1], "exited", 60)
    time.sleep(1.0)
    res = {"decisions": {e.instance: (e.result() or {}).get("decisions") for e in editors},
           "ids": {"valid": valid[0], "stale": stale[0], "badver": badver[0], "malicious": malicious[0], "otherws": otherws[0]},
           "claim_file": open(os.path.join(valid[1], "claim")).read() if os.path.exists(os.path.join(valid[1], "claim")) else None,
           "valid_status": [(s["instance"], s["event"], s.get("gen")) for s in owner.statuses(valid[1])],
           "valid_output": owner.outputs(valid[1]),
           "cmd_started": any(r["Name"] == "cmd.exe" for r in proc_table())}
    res["quit"] = [e.quit() for e in editors]
    return res


def s_restart(owner):
    sid, sdir, _ = owner.publish("restart", extra={"breakpoint": {"source": os.path.join(owner.ws, "poc.cpp"), "line": 20}})
    ed = Editor(owner, "i1")
    owner.wait_status(sdir, "exited", 60, count=2)
    time.sleep(1.0)
    r = ed.result() or {}
    res = {"resolveCalls": r.get("resolveCalls"), "resolveSubstitutedCalls": r.get("resolveSubstitutedCalls"), "factory": r.get("factory"),
           "trackers": r.get("trackers"), "status": [(s["event"], s.get("gen"), s.get("pid") or s.get("exitCode") or s.get("arguments")) for s in owner.statuses(sdir)],
           "outputs": owner.outputs(sdir)}
    res["quit"] = ed.quit()
    return res


def s_cancel(owner):
    sid, sdir, _ = owner.publish("cancel", program="w2_spawnchild.exe")
    ed = Editor(owner, "i1")
    owner.wait_status(sdir, "session-terminated", 40)
    time.sleep(1.5)
    res = {"status": [(s["event"], s.get("gen")) for s in owner.statuses(sdir)], "after": descendants_summary(owner)}
    res["quit"] = ed.quit()
    kill_grandchildren(owner)
    return res


def s_hold_and_kill(owner, target, host):
    sid, sdir, _ = owner.publish("hold", program="w2_spawnchild.exe",
                                 extra={"adapterHost": host, "breakpoint": {"source": os.path.join(owner.ws, "w2_spawnchild.cpp"), "line": 18}})
    ed = Editor(owner, "i1")
    stopped = owner.wait_status(sdir, "stopped", 60)
    time.sleep(1.0)
    table = proc_table()
    res = {"stopped": stopped, "before": descendants_summary(owner)}
    code = ed.own_code_processes(table)
    adapter = [r for r in table if (r["Name"] == "python.exe" and "w2_adapter_host.py" in (r.get("CommandLine") or "")) or (r["Name"] == "gdb.exe")]
    if target == "exthost":
        parent_ids = {r["ParentProcessId"] for r in adapter}
        victims = [r for r in code if r["ProcessId"] in parent_ids]
        res["exthost_cmdline_has"] = [("node.mojom.NodeService" in (v.get("CommandLine") or "")) for v in victims]
    else:
        victims = [r for r in code if r["ProcessId"] == ed.proc.pid] or [r for r in code if "--type=" not in (r.get("CommandLine") or "")]
    res["killed"] = len(victims)
    for v in victims:
        subprocess.run(["taskkill", "/F", "/PID", str(v["ProcessId"])], capture_output=True)  # single process, not the tree
    time.sleep(3.0)
    res["after"] = descendants_summary(owner)
    res["code_processes_left"] = len(ed.own_code_processes())
    locks = [n for n in os.listdir(sdir) if n.startswith("adapter-") and n.endswith(".lock")]
    res["adapter_lock_free"] = {}
    for n in locks:
        h = k32.CreateFileW(os.path.join(sdir, n), 0x40000000, 0, None, 3, 0x80, None)
        res["adapter_lock_free"][n] = h != wt.HANDLE(-1).value
        if h != wt.HANDLE(-1).value:
            k32.CloseHandle(h)
    res["status_tail"] = [(s["event"], s.get("gen")) for s in owner.statuses(sdir)][-4:]
    try:
        os.remove(os.path.join(sdir, "main.exe"))
        res["delete_exe"] = "deleted"
    except OSError as e:
        res["delete_exe"] = "kept (winerror %s)" % getattr(e, "winerror", e)
    res["quit"] = ed.quit()
    kill_grandchildren(owner)
    return res


def s_hold_locals(owner, safe, seconds):
    sid, sdir, _ = owner.publish("hold", program="w2_locals.exe",
                                 extra={"safePrinters": safe, "breakpoint": {"source": os.path.join(owner.ws, "w2_locals.cpp"), "line": 31}})
    ed = Editor(owner, "i1")
    stopped = owner.wait_status(sdir, "stopped", 60)
    print("STOPPED %s; hold %ss for a screenshot" % (stopped, seconds), flush=True)
    time.sleep(seconds)
    res = {"stopped": stopped, "quit": ed.quit()}
    return res


SCENARIOS = {
    "claim": s_claim,
    "restart": s_restart,
    "cancel": s_cancel,
    "kill_exthost_host": lambda o: s_hold_and_kill(o, "exthost", True),
    "kill_exthost_direct": lambda o: s_hold_and_kill(o, "exthost", False),
    "kill_main": lambda o: s_hold_and_kill(o, "main", True),
    "hold_locals_baseline": lambda o: s_hold_locals(o, False, float(os.environ.get("ATC_W2_HOLD", "45"))),
    "hold_locals_safe": lambda o: s_hold_locals(o, True, float(os.environ.get("ATC_W2_HOLD", "45"))),
}


def main():
    work = os.path.abspath(sys.argv[1])
    if os.path.normcase(work + os.sep).startswith(os.path.normcase(REPO + os.sep)):
        sys.exit("work_root must be outside the repository")
    out = {}
    for name in sys.argv[2:]:
        owner = Owner(work)
        owner.setup()
        try:
            out[name] = SCENARIOS[name](owner)
        except Exception as e:  # noqa: BLE001
            out[name] = {"error": repr(e)}
        finally:
            owner.close()
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
