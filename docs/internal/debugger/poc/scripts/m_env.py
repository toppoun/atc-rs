"""DBG0-M (macOS): tool locations and small helpers shared by the m_*.py scripts.

Override the tools with environment variables. Nothing here installs or configures tools.
"""
import os
import shutil
import subprocess
import sys


def _xcrun(tool):
    try:
        return subprocess.run(["xcrun", "-f", tool], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return tool


LLDB_DAP = os.environ.get("ATC_DBGM_LLDB_DAP") or _xcrun("lldb-dap")
LLDB = os.environ.get("ATC_DBGM_LLDB") or _xcrun("lldb")
# The /usr/bin shims set the SDK; the binary that `xcrun -f clang++` names does not find the headers.
CXX = os.environ.get("ATC_DBGM_CXX") or shutil.which("clang++") or "clang++"
# Optional second compiler for libstdc++ (for example Homebrew g++-16). Empty means skip.
GXX = os.environ.get("ATC_DBGM_GXX", "")
CODE = os.environ.get("ATC_DBGM_CODE", "/Applications/Visual Studio Code.app/Contents/MacOS/Code")

HERE = os.path.dirname(os.path.abspath(__file__))
POC = os.path.normpath(os.path.join(HERE, ".."))
CPP = os.path.join(POC, "cpp")
REPO = os.path.normpath(os.path.join(POC, "..", "..", "..", ".."))


def outside_repo(path):
    root = os.path.realpath(path)
    repo = os.path.realpath(REPO)
    if os.path.commonpath([root, repo]) == repo:
        sys.exit("work directory must be outside the repository")
    return root


def build(source, output, cwd, flags=("-std=c++23", "-g", "-O0"), compiler=None):
    cmd = [compiler or CXX, *flags, source, "-o", output]
    return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)


def proc_rows(match):
    """Rows (pid, ppid, pgid, sid, stat, command) of processes whose command contains `match`."""
    out = subprocess.run(["ps", "-axww", "-o", "pid=,ppid=,pgid=,stat=,command="], capture_output=True, text=True).stdout
    rows = []
    for line in out.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5 or match not in parts[4]:
            continue
        pid = int(parts[0])
        try:
            sid = os.getsid(pid)
        except OSError:
            sid = None
        rows.append({"pid": pid, "ppid": int(parts[1]), "pgid": int(parts[2]), "sid": sid, "stat": parts[3], "cmd": parts[4][:160]})
    return rows
