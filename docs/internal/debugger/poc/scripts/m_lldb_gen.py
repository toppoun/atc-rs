"""DBG0-M (macOS): per-launch generation handshake that runs inside LLDB (not a DAP proxy).

Loaded by lldb-dap through `launchCommands`:
    command script import <this file>
    atc-gen-launch <session_dir>

lldb-dap runs `launchCommands` for the first launch and again for every `restart` request, after it
killed the previous process (Apple lldb-dap lldb-1703, measured in DBG0-M). Each run:
1. claims the next generation number n by creating gen/<n>.request exclusively,
2. waits until the owner (atc-rs stand-in) has armed generation n and written gen/<n>.ready
   (JSON: stdin, stdout, stderr, cwd, args; or {"refuse": "<message>"}),
3. launches the target with exactly those paths through the SB API (no shell, no quoting),
   synchronously and stopped at the entry point, so that lldb-dap continues it,
4. writes gen/<n>.started (pid) for display only.
The session directory comes from the extension (never from a request file); the paths in
gen/<n>.ready come from the owner and must name files inside the session directory or the cwd.
"""
import json
import os
import subprocess
import time

import lldb

WAIT_SECONDS = 10
GUARD = os.path.join(os.path.dirname(os.path.abspath(__file__)), "m_group_guard.py")
GUARD_PYTHON = os.environ.get("ATC_DBGM_GUARD_PYTHON", "/usr/bin/python3")
_guards = []  # keep the Popen objects; later Popen calls reap finished guards


def __lldb_init_module(debugger, internal_dict):
    debugger.HandleCommand("command script add -o -f %s.launch atc-gen-launch" % __name__)


def _atomic_write(path, obj):
    tmp = "%s.%d.tmp" % (path, os.getpid())
    with open(tmp, "w") as f:
        json.dump(obj, f)
    os.rename(tmp, path)


def launch(debugger, command, exe_ctx, result, internal_dict):
    session = command.strip()
    if not os.path.isabs(session) or not os.path.isdir(session):
        result.SetError("atc-gen-launch: session directory is not valid")
        return
    gen_dir = os.path.join(session, "gen")
    n = 1
    while True:
        try:
            os.close(os.open(os.path.join(gen_dir, "%d.request" % n), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
            break
        except FileExistsError:
            n += 1
    ready = os.path.join(gen_dir, "%d.ready" % n)
    deadline = time.monotonic() + WAIT_SECONDS
    while not os.path.exists(ready):
        if time.monotonic() > deadline:
            result.SetError("atc-gen-launch: the owner did not arm generation %d" % n)
            return
        time.sleep(0.02)
    with open(ready) as f:
        spec = json.load(f)
    if spec.get("refuse"):
        result.SetError("atc: " + spec["refuse"])
        return
    target = debugger.GetSelectedTarget()
    info = lldb.SBLaunchInfo(spec.get("args", []))
    info.SetWorkingDirectory(spec["cwd"])
    info.AddOpenFileAction(0, spec["stdin"], True, False)
    info.AddOpenFileAction(1, spec["stdout"], False, True)
    info.AddOpenFileAction(2, spec["stderr"], False, True)
    info.SetLaunchFlags(info.GetLaunchFlags() | lldb.eLaunchFlagStopAtEntry)
    was_async = debugger.GetAsync()
    debugger.SetAsync(False)  # return only when the process is stopped at the entry point
    error = lldb.SBError()
    process = target.Launch(info, error)
    debugger.SetAsync(was_async)
    if error.Fail() or not process.IsValid():
        _atomic_write(os.path.join(gen_dir, "%d.failed" % n), {"error": error.GetCString()})
        result.SetError("atc-gen-launch: launch failed: %s" % error.GetCString())
        return
    pid = process.GetProcessID()
    if spec.get("guard"):
        # Join the debuggee's process group now, while the debuggee is alive and stopped at entry.
        guard = subprocess.Popen([GUARD_PYTHON, "-I", "-B", GUARD, str(pid), os.path.join(session, "owner.lock")],
                                 preexec_fn=lambda: os.setpgid(0, pid),  # LLDB's Python is 3.9: no process_group
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.DEVNULL, close_fds=True)
        _guards.append(guard)
        line = guard.stdout.readline().strip()
        if line != b"ready":
            process.Kill()
            result.SetError("atc-gen-launch: the group guard did not start (%r)" % line)
            return
    _atomic_write(os.path.join(gen_dir, "%d.started" % n), {"pid": pid, "guard": bool(spec.get("guard"))})
    result.AppendMessage("atc generation %d pid %d" % (n, pid))
