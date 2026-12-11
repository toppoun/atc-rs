"""DBG0 PoC: run the temporary extension in an isolated VS Code instance.

Isolation: a fresh --user-data-dir and --extensions-dir under <work_root>, so the user's
VS Code profile, settings and extensions are not read or modified.
Usage: python -I vscode_driver.py <work_root>
<work_root> must be the directory prepared by prepare.py and must be outside the repository.
Set ATC_DBG0_MODE=restart to exercise Restart.
"""
import json
import os
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from poc_env import CODE, GXX  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
EXTENSION = os.path.normpath(os.path.join(HERE, "..", "vscode-ext"))
REPO = os.path.normpath(os.path.join(HERE, "..", "..", "..", "..", ".."))


def main():
    root = os.path.abspath(sys.argv[1])
    if os.path.normcase(root + os.sep).startswith(os.path.normcase(REPO + os.sep)):
        sys.exit("work_root must be outside the repository: profiles and logs are written there")
    base = os.path.join(root, "dbg0-vscode")
    ws = os.path.join(base, "ws")
    user = os.path.join(base, "user-data")
    exts = os.path.join(base, "extensions")
    for d in (ws, user, exts):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    os.makedirs(os.path.join(user, "User"))
    with open(os.path.join(user, "User", "settings.json"), "w") as f:
        json.dump(
            {
                "security.workspace.trust.enabled": False,
                "telemetry.telemetryLevel": "off",
                "update.mode": "none",
                "extensions.autoCheckUpdates": False,
                "workbench.startupEditor": "none",
            },
            f,
        )
    poc = os.path.join(root, "dbg0 poc")
    for name in ("poc.cpp", "in.txt"):
        shutil.copy(os.path.join(poc, name), os.path.join(ws, name))
    # Compile inside the workspace so the debug info names the file the editor shows.
    subprocess.run([GXX, "-std=c++23", "-g", "-O0", "poc.cpp", "-o", "poc.exe"], cwd=ws, check=True)
    os.makedirs(os.path.join(ws, ".atc-dbg0"))
    proc = subprocess.Popen(
        [CODE, "--user-data-dir", user, "--extensions-dir", exts, "--extensionDevelopmentPath", EXTENSION,
         "--new-window", "--disable-workspace-trust", ws],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    time.sleep(10)
    request = {
        "sessionId": "s-0001",
        "program": os.path.join(ws, "poc.exe"),
        "args": "< in.txt > out-s-0001.txt 2> err-s-0001.txt",
        "cwd": ws,
        "source": os.path.join(ws, "poc.cpp"),
        "line": 20,
        "mode": os.environ.get("ATC_DBG0_MODE", "basic"),
    }
    with open(os.path.join(ws, ".atc-dbg0", "request.json"), "w") as f:
        json.dump(request, f)
    result_path = os.path.join(ws, ".atc-dbg0", "result.json")
    deadline = time.time() + 120
    while time.time() < deadline and not os.path.exists(result_path):
        time.sleep(1)
    time.sleep(3)
    out = {"result": json.load(open(result_path)) if os.path.exists(result_path) else None}
    try:
        out["code_exit"] = proc.wait(20)
    except subprocess.TimeoutExpired:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
        out["code_exit"] = "killed after timeout"
    for name in ("out-s-0001.txt", "err-s-0001.txt"):
        p = os.path.join(ws, name)
        out[name] = open(p, "rb").read().decode() if os.path.exists(p) else None
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
