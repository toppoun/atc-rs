"""DBG0-W2: a thin "adapter host" that runs the debug adapter inside a Job Object.

Usage (as the adapter executable): python -I -B -u w2_adapter_host.py [--lock <file>] <adapter> [args...]
The host puts itself in a new job with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, then starts the
adapter with the inherited stdin/stdout/stderr (it does not read or rewrite DAP), and waits.
Processes created by the adapter (the debuggee and its children) join the job, so when the
host ends for any reason the whole tree ends. With --lock, it holds the file open without
sharing while it lives, which an owner can test for liveness without using a PID.
Investigation material only.
"""
import ctypes
import ctypes.wintypes as wt
import subprocess
import sys

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
JobObjectExtendedLimitInformation = 9
JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE = 0x2000


class IO_COUNTERS(ctypes.Structure):
    _fields_ = [(n, ctypes.c_ulonglong) for n in ("ReadOperationCount", "WriteOperationCount", "OtherOperationCount", "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]


class JOBOBJECT_BASIC_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("PerProcessUserTimeLimit", ctypes.c_longlong),
        ("PerJobUserTimeLimit", ctypes.c_longlong),
        ("LimitFlags", wt.DWORD),
        ("MinimumWorkingSetSize", ctypes.c_size_t),
        ("MaximumWorkingSetSize", ctypes.c_size_t),
        ("ActiveProcessLimit", wt.DWORD),
        ("Affinity", ctypes.c_size_t),
        ("PriorityClass", wt.DWORD),
        ("SchedulingClass", wt.DWORD),
    ]


class JOBOBJECT_EXTENDED_LIMIT_INFORMATION(ctypes.Structure):
    _fields_ = [
        ("BasicLimitInformation", JOBOBJECT_BASIC_LIMIT_INFORMATION),
        ("IoInfo", IO_COUNTERS),
        ("ProcessMemoryLimit", ctypes.c_size_t),
        ("JobMemoryLimit", ctypes.c_size_t),
        ("PeakProcessMemoryUsed", ctypes.c_size_t),
        ("PeakJobMemoryUsed", ctypes.c_size_t),
    ]


k32.CreateJobObjectW.restype = wt.HANDLE
k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wt.LPCWSTR]
k32.SetInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD]
k32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
k32.GetCurrentProcess.restype = wt.HANDLE
k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]


def main():
    args = sys.argv[1:]
    lock = None
    if args[:1] == ["--lock"]:
        # GENERIC_WRITE, no sharing, OPEN_ALWAYS: held until this process ends.
        lock = k32.CreateFileW(args[1], 0x40000000, 0, None, 4, 0x80, None)
        if lock == wt.HANDLE(-1).value:
            sys.stderr.write("adapter host: lock is held by another process\n")
            return 3
        args = args[2:]
    job = k32.CreateJobObjectW(None, None)
    info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not k32.SetInformationJobObject(job, JobObjectExtendedLimitInformation, ctypes.byref(info), ctypes.sizeof(info)):
        sys.stderr.write("adapter host: SetInformationJobObject failed %d\n" % ctypes.get_last_error())
        return 3
    if not k32.AssignProcessToJobObject(job, k32.GetCurrentProcess()):
        sys.stderr.write("adapter host: AssignProcessToJobObject failed %d\n" % ctypes.get_last_error())
        return 3
    return subprocess.Popen(args).wait()


if __name__ == "__main__":
    sys.exit(main())
