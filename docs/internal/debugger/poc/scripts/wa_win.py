"""DBG1-WA (Windows): job objects, locks, process identities and file publication shared by wa_*.py.

Investigation material only; not product code. Definitions of W2 and W3 are reused unchanged.
"""
import ctypes
import ctypes.wintypes as wt
import json
import msvcrt
import os
import sys
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
from w2_adapter_host import (JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,  # noqa: E402
                             JobObjectExtendedLimitInformation)
from w2_pipe_server import SECURITY_ATTRIBUTES, adv, current_user_sid  # noqa: E402

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]
k32.LockFileEx.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, ctypes.c_void_p]
k32.CloseHandle.argtypes = [wt.HANDLE]
k32.MoveFileExW.argtypes = [wt.LPCWSTR, wt.LPCWSTR, wt.DWORD]
k32.CreateJobObjectW.restype = wt.HANDLE
k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wt.LPCWSTR]
k32.OpenJobObjectW.restype = wt.HANDLE
k32.OpenJobObjectW.argtypes = [wt.DWORD, wt.BOOL, wt.LPCWSTR]
k32.SetInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD]
k32.QueryInformationJobObject.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p]
k32.AssignProcessToJobObject.argtypes = [wt.HANDLE, wt.HANDLE]
k32.TerminateJobObject.argtypes = [wt.HANDLE, wt.UINT]
k32.IsProcessInJob.argtypes = [wt.HANDLE, wt.HANDLE, ctypes.POINTER(wt.BOOL)]
k32.OpenProcess.restype = wt.HANDLE
k32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
k32.GetExitCodeProcess.argtypes = [wt.HANDLE, ctypes.POINTER(wt.DWORD)]
k32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
k32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
k32.GetProcessTimes.argtypes = [wt.HANDLE] + [ctypes.c_void_p] * 4
ntdll = ctypes.WinDLL("ntdll")
for _name in ("NtResumeProcess", "NtSuspendProcess"):
    getattr(ntdll, _name).argtypes = [wt.HANDLE]

INVALID = wt.HANDLE(-1).value
PYTHON = sys._base_executable  # a venv's python.exe starts a second process, which would blur the results
SHARE_READ_WRITE = 3  # no delete sharing: the name cannot be replaced while the lock file is open
ALREADY_EXISTS, SHARING_VIOLATION, LOCK_VIOLATION = 183, 32, 33


def failed(what):
    return ctypes.WinError(ctypes.get_last_error(), what)


def now():
    return time.monotonic()  # QueryPerformanceCounter: the same clock in every process, also in Node's hrtime


class Job:
    """A named kill-on-close job with a DACL for the current user only."""

    def __init__(self, handle, name):
        self.handle, self.name = handle, name

    @classmethod
    def create(cls, name):
        sd = ctypes.c_void_p()
        adv.ConvertStringSecurityDescriptorToSecurityDescriptorW("D:P(A;;GA;;;%s)" % current_user_sid(), 1, ctypes.byref(sd), None)
        sa = SECURITY_ATTRIBUTES(ctypes.sizeof(SECURITY_ATTRIBUTES), sd, False)
        ctypes.set_last_error(0)
        handle = k32.CreateJobObjectW(ctypes.byref(sa), name)
        error = ctypes.get_last_error()
        if not handle or error == ALREADY_EXISTS:  # somebody else's object has this name: never use it
            if handle:
                k32.CloseHandle(handle)
            raise ctypes.WinError(error, "CreateJobObject")
        info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not k32.SetInformationJobObject(handle, JobObjectExtendedLimitInformation, ctypes.byref(info), ctypes.sizeof(info)):
            raise failed("SetInformationJobObject")
        return cls(handle, name)

    @classmethod
    def open(cls, name):
        """None if no process has a handle to a job of this name any more."""
        handle = k32.OpenJobObjectW(0x1 | 0x4 | 0x8, False, name)  # ASSIGN_PROCESS | QUERY | TERMINATE
        if handle:
            return cls(handle, name)
        if ctypes.get_last_error() == 2:
            return None
        raise failed("OpenJobObject")

    def assign(self, process):
        if not k32.AssignProcessToJobObject(self.handle, process):
            raise failed("AssignProcessToJobObject")

    def active(self):
        info = (ctypes.c_longlong * 6)()  # JOBOBJECT_BASIC_ACCOUNTING_INFORMATION: 4 times, then 4 DWORDs
        if not k32.QueryInformationJobObject(self.handle, 1, ctypes.byref(info), ctypes.sizeof(info), None):
            raise failed("QueryInformationJobObject")
        return info[5] & 0xFFFFFFFF

    def pids(self):
        buf = (ctypes.c_size_t * 257)()
        if not k32.QueryInformationJobObject(self.handle, 3, ctypes.byref(buf), ctypes.sizeof(buf), None):
            raise failed("QueryInformationJobObject")
        return list(buf[1:1 + (buf[0] >> 32)])

    def has(self, process):
        inside = wt.BOOL()
        if not k32.IsProcessInJob(process, self.handle, ctypes.byref(inside)):
            raise failed("IsProcessInJob")
        return bool(inside.value)

    def terminate(self, code=1):
        if not k32.TerminateJobObject(self.handle, code):
            raise failed("TerminateJobObject")

    def living(self):
        """Every process of this system that belongs to the job and has not ended.

        TerminateJobObject sets the count of active processes to 0 at once, and the list of their numbers
        to nothing, while all of them still exist (`wa_job.py terminate`). A process keeps its membership
        until the end, so only a look at every process shows that none is left. A process that cannot be
        opened is another user's or a protected one; those cannot be in a job of this user."""
        found = []
        for pid, _, _ in env.process_table():
            try:
                process = Process(pid)
            except OSError:
                continue
            if process.alive() and self.has(process.handle):
                found.append(process)
            else:
                process.close()
        return found

    def wait_gone(self, seconds):
        """The time until no process of the job was left, or None. No member can start another one after
        TerminateJobObject, so waiting for those that are found is enough; the last look confirms it."""
        started = now()
        while True:
            living = self.living()
            if not living:
                return now() - started
            for process in living:
                k32.WaitForSingleObject(process.handle, max(0, int((seconds - (now() - started)) * 1000)))
                process.close()
            if now() - started > seconds:
                return None

    def wait_empty(self, seconds):
        """The time until the job counted no active process, or None. This is NOT the end of them."""
        started = now()
        while self.active():
            if now() - started > seconds:
                return None
            time.sleep(0.001)
        return now() - started

    def close(self):
        if self.handle:
            k32.CloseHandle(self.handle)
            self.handle = None


class Process:
    """An open handle: its state, exit code and creation time are about this process and no later one."""

    def __init__(self, pid, terminate=False):
        self.pid = pid
        self.handle = k32.OpenProcess(0x00100000 | 0x1000 | (1 if terminate else 0), False, pid)
        if not self.handle:
            raise failed("OpenProcess")

    def created(self):
        times = [wt.FILETIME() for _ in range(4)]
        if not k32.GetProcessTimes(self.handle, *[ctypes.byref(t) for t in times]):
            raise failed("GetProcessTimes")
        return times[0].dwHighDateTime << 32 | times[0].dwLowDateTime

    def alive(self):
        return k32.WaitForSingleObject(self.handle, 0) == 258

    def exit_code(self):
        """The code that Windows recorded. None while it runs."""
        code = wt.DWORD()
        if self.alive() or not k32.GetExitCodeProcess(self.handle, ctypes.byref(code)):
            return None
        return code.value

    def kill(self, code=1):
        k32.TerminateProcess(self.handle, code)

    def close(self):
        if self.handle:
            k32.CloseHandle(self.handle)
            self.handle = None


def own_job_limits():
    """The limit flags of the innermost job that this process is in, or None."""
    info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION()
    inside = wt.BOOL()
    k32.IsProcessInJob(wt.HANDLE(-1), None, ctypes.byref(inside))
    if not inside or not k32.QueryInformationJobObject(None, JobObjectExtendedLimitInformation, ctypes.byref(info), ctypes.sizeof(info), None):
        return None
    names = {0x2000: "KILL_ON_JOB_CLOSE", 0x1000: "SILENT_BREAKAWAY_OK", 0x800: "BREAKAWAY_OK", 0x400: "DIE_ON_UNHANDLED_EXCEPTION"}
    return [name for bit, name in names.items() if info.BasicLimitInformation.LimitFlags & bit]


def parent_process():
    """The process that started this one. A process that got the parent's number later is younger."""
    me = os.getpid()
    parent = next(ppid for pid, ppid, _ in env.process_table() if pid == me)
    found, self_ = Process(parent), Process(me)
    if found.created() >= self_.created():
        raise OSError("the parent is gone")
    return found


def open_handle(path, access=0xC0000000, share=SHARE_READ_WRITE, disposition=3, flags=0):
    handle = k32.CreateFileW(path, access, share, None, disposition, flags or 0x80, None)
    if handle in (None, INVALID):
        raise failed(path)
    return handle


def try_lock(handle, exclusive=True):
    """The whole file, as std::fs::File::try_lock does."""
    overlapped = (ctypes.c_byte * 32)()
    if k32.LockFileEx(handle, 1 | (2 if exclusive else 0), 0, 0xFFFFFFFF, 0xFFFFFFFF, ctypes.byref(overlapped)):
        return True
    if ctypes.get_last_error() in (LOCK_VIOLATION, 997):
        return False
    raise failed("LockFileEx")


class Lock:
    """Held until it is closed or its process ends."""

    def __init__(self, path, create=True):
        self.path = path
        self.handle = open_handle(path, disposition=1 if create else 3)
        if not try_lock(self.handle):
            k32.CloseHandle(self.handle)
            raise OSError("%s is locked" % path)

    def close(self):
        if self.handle:
            k32.CloseHandle(self.handle)
            self.handle = None


def is_locked(path):
    handle = open_handle(path, access=0x80000000)
    try:
        return not try_lock(handle, exclusive=False)
    finally:
        k32.CloseHandle(handle)


def move(source, target):
    """MoveFileExW without MOVEFILE_REPLACE_EXISTING. Returns 0 or the error."""
    return 0 if k32.MoveFileExW(source, target, 0) else ctypes.get_last_error()


def publish(path, value):
    """Complete, and only if the name is unused."""
    temporary = os.path.join(os.path.dirname(path), ".%s.tmp" % uuid.uuid4().hex)
    with open(temporary, "x", encoding="utf-8") as file:
        json.dump(value, file, ensure_ascii=False)
    error = move(temporary, path)
    if error:
        os.remove(temporary)
        raise ctypes.WinError(error, path)


def _open_shared(path, flags):
    """Also shared for deletion, as Rust and Node open files. Without that, opening a file in the moment
    in which it is published fails now and then (`wa_store.py publish_read`)."""
    return msvcrt.open_osfhandle(open_handle(path, 0x80000000, 7), os.O_RDONLY)


def read(path):
    try:
        with open(path, encoding="utf-8", opener=_open_shared) as file:
            return json.load(file)
    except FileNotFoundError:
        return None


def wait_for(condition, seconds, pause=0.005):
    deadline = now() + seconds
    while True:
        value = condition()
        if value:
            return value
        if now() > deadline:
            return None
        time.sleep(pause)


def show(name, result):
    """One line for each fact."""
    print("%s:" % name)
    for key, value in result.items() if isinstance(result, dict) else [("", result)]:
        print("  %s: %s" % (key, value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)))
    sys.stdout.flush()
