"""DBG0-W3 (Windows): tool locations and helpers shared by the w3_*.py scripts.

Two LLDB builds are compared and never mixed. Override the locations with environment variables:
  ATC_W3_LLDB22  bin directory of the LLDB with Python (default: the MSYS2 UCRT64 install)
  ATC_W3_LLDB23  bin directory of an isolated LLDB without Python (no default; empty skips it)
  ATC_W3_UCRT    bin directory of the MSYS2 UCRT64 toolchain (g++, gdb, the runtime DLLs)
Every script first puts itself in a kill-on-close job (guard_self), so whatever a failed or hung
scenario leaves behind ends with the script. Nothing here installs or configures tools.
"""
import ctypes
import ctypes.wintypes as wt
import os
import subprocess
import sys

UCRT = os.environ.get("ATC_W3_UCRT", r"C:\msys64\ucrt64\bin")
LLDB_BIN = {"22": os.environ.get("ATC_W3_LLDB22", UCRT), "23": os.environ.get("ATC_W3_LLDB23", "")}
GXX = os.path.join(UCRT, "g++.exe")
GDB = os.path.join(UCRT, "gdb.exe")

HERE = os.path.dirname(os.path.abspath(__file__))
POC = os.path.normpath(os.path.join(HERE, ".."))
CPP = os.path.join(POC, "cpp")
REPO = os.path.normpath(os.path.join(POC, "..", "..", "..", ".."))

INPUTS = {
    "in.txt": b"5\n3 1 4 1 5\n",
    "crlf.in": b"3\r\n10 20 30\r\nextra tokens\r\n",
    "ctrlz.in": b"A\x1aB\r\nC",
    "nul.in": b"1\n\x00\xff\xfe2\n",
    "empty.in": b"",
    "io.in": b"3\n",
}


def versions():
    return [v for v in ("22", "23") if LLDB_BIN[v]]


def lldb_dap(version):
    return os.path.join(LLDB_BIN[version], "lldb-dap.exe")


def child_env(path=None):
    """A minimal PATH, so that a result never depends on the shell that started the script."""
    env = dict(os.environ)
    system = os.environ.get("SystemRoot", r"C:\Windows")
    env["PATH"] = path if path is not None else os.pathsep.join([UCRT, os.path.join(system, "System32"), system])
    return env


def outside_repo(path):
    root = os.path.abspath(path)
    if os.path.normcase(root + os.sep).startswith(os.path.normcase(REPO + os.sep)):
        sys.exit("work directory must be outside the repository")
    return root


def build(source, output, cwd, flags=("-std=c++23", "-g", "-O0")):
    """MinGW as/ld cannot open non-ASCII output paths: build under an ASCII name, then move."""
    tmp = os.path.join(cwd, "w3_build_tmp.exe")
    if not tmp.isascii():
        tmp = os.path.join(os.environ["TEMP"], "w3_build_tmp_%d.exe" % os.getpid())
    r = subprocess.run([GXX, *flags, source, "-o", tmp], cwd=cwd, capture_output=True, text=True,
                       encoding="utf-8", errors="replace", env=child_env())
    if r.returncode == 0:
        os.replace(tmp, os.path.join(cwd, output))
    return r


def markers(path):
    """Line numbers of the "// BP:<tag>" markers of a PoC source."""
    found = {}
    with open(path, encoding="utf-8") as f:
        for n, line in enumerate(f, 1):
            if "// BP:" in line:
                found[line.split("// BP:")[1].split()[0]] = n
    return found


def guard_self():
    """Put this script in a kill-on-close job: no process it starts can outlive it."""
    from w2_adapter_host import (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                                 JobObjectExtendedLimitInformation, k32)
    job = k32.CreateJobObjectW(None, None)
    info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not (k32.SetInformationJobObject(job, JobObjectExtendedLimitInformation, ctypes.byref(info), ctypes.sizeof(info))
            and k32.AssignProcessToJobObject(job, k32.GetCurrentProcess())):
        sys.exit("could not create the guard job: %d" % ctypes.get_last_error())
    return job


def utf8_stdout():
    sys.stdout.reconfigure(encoding="utf-8")


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("dwSize", wt.DWORD), ("cntUsage", wt.DWORD), ("th32ProcessID", wt.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", wt.DWORD), ("cntThreads", wt.DWORD),
                ("th32ParentProcessID", wt.DWORD), ("pcPriClassBase", wt.LONG), ("dwFlags", wt.DWORD),
                ("szExeFile", wt.WCHAR * 260)]


_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.CreateToolhelp32Snapshot.restype = wt.HANDLE
_k32.CreateToolhelp32Snapshot.argtypes = [wt.DWORD, wt.DWORD]
_k32.Process32FirstW.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
_k32.Process32NextW.argtypes = [wt.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
_k32.OpenProcess.restype = wt.HANDLE
_k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
_k32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
_k32.CloseHandle.argtypes = [wt.HANDLE]
_k32.GetProcessTimes.argtypes = [wt.HANDLE] + [ctypes.c_void_p] * 4


def process_table():
    """[(pid, parent pid, image name)] of all processes (read only)."""
    snap = _k32.CreateToolhelp32Snapshot(2, 0)
    entry = PROCESSENTRY32W()
    entry.dwSize = ctypes.sizeof(entry)
    rows = []
    ok = _k32.Process32FirstW(snap, ctypes.byref(entry))
    while ok:
        rows.append((entry.th32ProcessID, entry.th32ParentProcessID, entry.szExeFile))
        ok = _k32.Process32NextW(snap, ctypes.byref(entry))
    _k32.CloseHandle(snap)
    return rows


class Tracked:
    """Holds a handle, so liveness is about this exact process and never about a reused PID."""

    def __init__(self, pid, name=""):
        self.pid, self.name = pid, name
        self.handle = _k32.OpenProcess(0x00100000 | 0x1000, False, pid)  # SYNCHRONIZE | QUERY_LIMITED_INFORMATION

    def created(self):
        times = [wt.FILETIME() for _ in range(4)]
        if not self.handle or not _k32.GetProcessTimes(self.handle, *[ctypes.byref(t) for t in times]):
            return None
        return times[0].dwHighDateTime << 32 | times[0].dwLowDateTime

    def alive(self):
        return bool(self.handle) and _k32.WaitForSingleObject(self.handle, 0) == 258  # WAIT_TIMEOUT

    def close(self):
        if self.handle:
            _k32.CloseHandle(self.handle)
            self.handle = None


def descendants(root):
    """Tracked handles of the current descendants of `root` (a process this script started).

    Windows keeps the parent's PID in a process after the parent ended and may give that PID to a new
    process. A child must therefore be younger than its parent; anything else is somebody else's process.
    (Without this check an unrelated process appeared in a tree during DBG0-W3.)"""
    rows, out = process_table(), []
    todo = [Tracked(root)]
    while todo:
        parent = todo.pop()
        born = parent.created()
        for pid, ppid, name in rows:
            if ppid != parent.pid or pid == parent.pid:
                continue
            child = Tracked(pid, name)
            if born is None or child.created() is None or child.created() < born:
                child.close()
                continue
            out.append(child)
            todo.append(child)
        if parent not in out:
            parent.close()
    return out
