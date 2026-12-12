"""DBG0-W3: adapter host for Windows that also notices the owner's end. It does not read DAP.

Usage (as the adapter executable):
  python -I -B -u w3_adapter_host.py --lock <adapter-n.lock> --owner <owner.alive> [--job <name>] -- <adapter> [args...]

Differences from w2_adapter_host.py:
- The host stays outside the job. It starts the adapter suspended, assigns it to a kill-on-close job
  and resumes it (the pattern of atc-rs's runner), so nothing runs outside the job.
- A thread waits for a byte-range lock that the owner holds on <owner.alive>. Windows releases it when
  the owner's process ends for any reason, and the owner can release it on purpose to force the end
  of a session whose adapter no longer answers. A busy or suspended owner keeps the lock.
- The host ends the job, waits until no process is left in it, and then exits and gives up
  <adapter-n.lock>. A free lock alone does not prove that: the lock is also free when the host itself
  was killed (Windows then closes the job handle and ends the processes shortly after), and this PoC
  stops waiting after 10 s. A product has to record a confirmed end and tell the three cases apart.
Exit codes: the adapter's, 3 (setup failed), 4 (the owner was already gone), 5 (ended for the owner).
"""
import ctypes
import ctypes.wintypes as wt
import os
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from w2_adapter_host import (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,  # noqa: E402
                             JobObjectExtendedLimitInformation, k32)
from w3_owner import INVALID, lock_range, open_file  # noqa: E402

CREATE_SUSPENDED = 0x4
k32.TerminateJobObject.argtypes = [wt.HANDLE, wt.UINT]
k32.QueryInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p]
ntdll = ctypes.WinDLL("ntdll")
ntdll.NtResumeProcess.argtypes = [wt.HANDLE]


class ACCOUNTING(ctypes.Structure):
    _fields_ = [("times", ctypes.c_longlong * 4), ("faults", wt.DWORD), ("total", wt.DWORD), ("active", wt.DWORD), ("terminated", wt.DWORD)]


def active(job):
    info = ACCOUNTING()
    k32.QueryInformationJobObject(job, 1, ctypes.byref(info), ctypes.sizeof(info), None)
    return info.active


def main(argv):
    split = argv.index("--")
    options, command = dict(zip(argv[:split:2], argv[1:split:2])), argv[split + 1:]
    lock = open_file(options["--lock"], 0, 0x40000000)  # no sharing; held until this process ends
    if lock == INVALID:
        return 3
    job = k32.CreateJobObjectW(None, options.get("--job"))
    info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    if not k32.SetInformationJobObject(job, JobObjectExtendedLimitInformation, ctypes.byref(info), ctypes.sizeof(info)):
        return 3
    alive = open_file(options["--owner"], 7, 0x80000000, 3)
    if alive == INVALID or lock_range(alive, False):
        return 4  # nobody holds the owner's lock: start nothing
    adapter = subprocess.Popen(command, creationflags=CREATE_SUSPENDED)
    if not k32.AssignProcessToJobObject(job, wt.HANDLE(int(adapter._handle))):
        adapter.kill()
        return 3
    ended_for_owner = threading.Event()

    def owner_watch():
        lock_range(alive, True)  # blocks until the owner is gone or lets go
        ended_for_owner.set()
        k32.TerminateJobObject(job, 5)

    threading.Thread(target=owner_watch, daemon=True).start()
    ntdll.NtResumeProcess(int(adapter._handle))
    code = adapter.wait()
    # The adapter is gone: end what it left behind (the debuggee's children), then confirm it.
    k32.TerminateJobObject(job, 5)
    deadline = time.monotonic() + 10
    while active(job) and time.monotonic() < deadline:
        time.sleep(0.005)
    return 5 if ended_for_owner.is_set() else code


if __name__ == "__main__":
    result = main(sys.argv[1:])
    sys.stderr.flush()
    os._exit(result)  # the daemon thread may still be blocked in the kernel
