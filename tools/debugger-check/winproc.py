"""Processes on Windows for the debugger checks.

The process table with the start time of every process, a job that the run joins before it starts
anything (it ends everything that is left when the run ends), and ending, pausing, or looking into
processes of the run. A process is only touched when it is still the one with that number and start
time, and when the system says that it is in the job that this run made. Without such a job, or when
any of this cannot be told, nothing is done and NotOwned is raised (`ownership.py` decides), also for
whoever uses this module directly. The handle that was checked is the one that is used, and of
several processes either all are proven first or none is touched (`open_all`). Also a reading of a
file that lets others remove it meanwhile (`read_shared`).

Nothing is opened or touched when this module is imported.
"""
import contextlib
import ctypes
import msvcrt
import os
from ctypes import wintypes

import ownership
from ownership import NotOwned

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll")

QUERY_LIMITED = 0x1000
QUERY = 0x0400
VM_READ = 0x0010
DUP_HANDLE = 0x0040
TERMINATE = 0x0001
SUSPEND_RESUME = 0x0800
SYNCHRONIZE = 0x00100000
INVALID_HANDLE = ctypes.c_void_p(-1).value


class FILETIME(ctypes.Structure):
    _fields_ = [("low", wintypes.DWORD), ("high", wintypes.DWORD)]


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("usage", wintypes.DWORD), ("pid", wintypes.DWORD),
                ("heap", ctypes.c_size_t), ("module", wintypes.DWORD), ("threads", wintypes.DWORD),
                ("parent", wintypes.DWORD), ("priority", ctypes.c_long), ("flags", wintypes.DWORD),
                ("exe", wintypes.WCHAR * 260)]


class IO_COUNTERS(ctypes.Structure):
    _fields_ = [(name, ctypes.c_ulonglong) for name in ("ro", "wo", "oo", "rt", "wt", "ot")]


class BASIC_LIMIT(ctypes.Structure):
    _fields_ = [("user_time", ctypes.c_int64), ("job_user_time", ctypes.c_int64), ("flags", wintypes.DWORD),
                ("min_ws", ctypes.c_size_t), ("max_ws", ctypes.c_size_t), ("processes", wintypes.DWORD),
                ("affinity", ctypes.c_size_t), ("priority", wintypes.DWORD), ("scheduling", wintypes.DWORD)]


class EXTENDED_LIMIT(ctypes.Structure):
    _fields_ = [("basic", BASIC_LIMIT), ("io", IO_COUNTERS), ("process_memory", ctypes.c_size_t),
                ("job_memory", ctypes.c_size_t), ("peak_process", ctypes.c_size_t), ("peak_job", ctypes.c_size_t)]


class BASIC_INFORMATION(ctypes.Structure):
    _fields_ = [("exit_status", ctypes.c_long), ("peb", ctypes.c_void_p), ("affinity", ctypes.c_size_t),
                ("priority", ctypes.c_long), ("pid", ctypes.c_size_t), ("parent", ctypes.c_size_t)]


def _declare(library, name, result, *arguments):
    function = getattr(library, name)
    function.restype = result
    function.argtypes = list(arguments)
    return function


H, D, B = wintypes.HANDLE, wintypes.DWORD, wintypes.BOOL
_snapshot = _declare(kernel32, "CreateToolhelp32Snapshot", H, D, D)
_first = _declare(kernel32, "Process32FirstW", B, H, ctypes.POINTER(PROCESSENTRY32W))
_next = _declare(kernel32, "Process32NextW", B, H, ctypes.POINTER(PROCESSENTRY32W))
_open = _declare(kernel32, "OpenProcess", H, D, B, D)
_close = _declare(kernel32, "CloseHandle", B, H)
_times = _declare(kernel32, "GetProcessTimes", B, H, *[ctypes.POINTER(FILETIME)] * 4)
_terminate = _declare(kernel32, "TerminateProcess", B, H, wintypes.UINT)
_create_job = _declare(kernel32, "CreateJobObjectW", H, ctypes.c_void_p, wintypes.LPCWSTR)
_set_job = _declare(kernel32, "SetInformationJobObject", B, H, ctypes.c_int, ctypes.c_void_p, D)
_assign = _declare(kernel32, "AssignProcessToJobObject", B, H, H)
_in_job = _declare(kernel32, "IsProcessInJob", B, H, H, ctypes.POINTER(B))
_current = _declare(kernel32, "GetCurrentProcess", H)
_wait = _declare(kernel32, "WaitForSingleObject", D, H, D)
_read_memory = _declare(kernel32, "ReadProcessMemory", B, H, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_size_t,
                        ctypes.POINTER(ctypes.c_size_t))
_duplicate = _declare(kernel32, "DuplicateHandle", B, H, H, H, ctypes.POINTER(H), D, B, D)
_file_type = _declare(kernel32, "GetFileType", D, H)
_pipe_info = _declare(kernel32, "GetNamedPipeInfo", B, H, ctypes.POINTER(D), ctypes.c_void_p, ctypes.c_void_p,
                      ctypes.c_void_p)
_query = _declare(ntdll, "NtQueryInformationProcess", ctypes.c_long, H, wintypes.ULONG, ctypes.c_void_p,
                  wintypes.ULONG, ctypes.POINTER(wintypes.ULONG))
_query_file = _declare(ntdll, "NtQueryInformationFile", ctypes.c_long, H, ctypes.c_void_p, ctypes.c_void_p,
                       wintypes.ULONG, ctypes.c_int)
_suspend = _declare(ntdll, "NtSuspendProcess", ctypes.c_long, H)
_resume = _declare(ntdll, "NtResumeProcess", ctypes.c_long, H)
_create_file = _declare(kernel32, "CreateFileW", H, wintypes.LPCWSTR, D, D, ctypes.c_void_p, D, D, H)
try:
    _same = _declare(ctypes.WinDLL("kernelbase"), "CompareObjectHandles", B, H, H)
except AttributeError:  # Before Windows 10.
    _same = None

# The job of this run: only one that `make_job` made proves anything.
JOB = None
_made = set()
_commands = {}


def make_job(ends_members=True):
    """A new job without a name, so that nothing outside of this run can open it. With
    `ends_members`, the system ends all of its members when this process ends."""
    job = _create_job(None, None)
    if not job:
        raise ctypes.WinError(ctypes.get_last_error())
    if ends_members:
        limit = EXTENDED_LIMIT()
        limit.basic.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not _set_job(job, 9, ctypes.byref(limit), ctypes.sizeof(limit)):
            error = ctypes.WinError(ctypes.get_last_error())
            _close(job)
            raise error
    _made.add(job)
    return job


def close_job(job):
    """Closes a job of `make_job`, which proves nothing any more."""
    _made.discard(job)
    _close(job)


def join_job():
    """Puts this process in a new job that ends all of its members when this process ends. Must be
    called before anything is started, so that nothing of the run can be outside of it."""
    global JOB
    job = make_job()
    if not _assign(job, _current()):
        error = ctypes.WinError(ctypes.get_last_error())
        close_job(job)
        raise error
    JOB = job


def _start(handle):
    created, ended, kernel, user = FILETIME(), FILETIME(), FILETIME(), FILETIME()
    if not _times(handle, ctypes.byref(created), ctypes.byref(ended), ctypes.byref(kernel), ctypes.byref(user)):
        return None
    return created.high << 32 | created.low


def _command(handle, fallback):
    size = wintypes.ULONG(0)
    buffer = ctypes.create_string_buffer(8192)
    for _ in range(2):
        status = _query(handle, 60, buffer, len(buffer), ctypes.byref(size))  # ProcessCommandLineInformation
        if status == 0:
            length = int.from_bytes(buffer.raw[0:2], "little")
            address = int.from_bytes(buffer.raw[8:16], "little")
            return ctypes.wstring_at(address, length // 2)
        if size.value <= len(buffer):
            break
        buffer = ctypes.create_string_buffer(size.value)
    return fallback


def table():
    """{(pid, start time): (parent, command, False)} of the processes that this user can look at."""
    snapshot = _snapshot(2, 0)  # TH32CS_SNAPPROCESS
    if snapshot == INVALID_HANDLE:
        raise ctypes.WinError(ctypes.get_last_error())
    found = {}
    try:
        entry = PROCESSENTRY32W()
        entry.size = ctypes.sizeof(entry)
        more = _first(snapshot, ctypes.byref(entry))
        while more:
            handle = _open(QUERY_LIMITED, False, entry.pid) if entry.pid else None
            if handle:
                try:
                    start = _start(handle)
                    if start is not None:
                        key = entry.pid, start
                        if key not in _commands:
                            _commands[key] = _command(handle, entry.exe)
                        found[key] = (entry.parent, _commands[key], False)
                finally:
                    _close(handle)
            more = _next(snapshot, ctypes.byref(entry))
    finally:
        _close(snapshot)
    return found


def start_of(pid):
    handle = _open(QUERY_LIMITED, False, pid)
    if not handle:
        return None
    try:
        return _start(handle)
    finally:
        _close(handle)


def _has_job():
    """Whether `JOB` is a job that this run made. Without one, IsProcessInJob would ask about any job."""
    return JOB is not None and JOB in _made


def _ended(handle, milliseconds=0):
    """Whether the process has ended (or does within that time), or None when that cannot be told."""
    return {0: True, 0x102: False}.get(_wait(handle, milliseconds))


def _member(handle):
    """Whether the process is in the job of this run, or None when that cannot be told."""
    member = B(False)
    if not _has_job() or not _in_job(handle, JOB, ctypes.byref(member)):
        return None
    return bool(member.value)


def open_exact(key, access, what="opening it"):
    """A handle of the process `key` (number, start time) of this run, or None when it has ended.
    NotOwned when it is not proven to be the same process, and in the job of this run."""
    run = os.getpid(), _start(_current())
    reason = ownership.refused_before_opening(key, run, _has_job())
    if reason:
        raise NotOwned(what, [(key, reason)])
    handle = _open(access | QUERY_LIMITED | SYNCHRONIZE, False, key[0])
    if not handle:
        verdict, reason = ownership.judge_windows(key, run, _has_job(), error=ctypes.get_last_error())
    else:
        try:
            verdict, reason = ownership.judge_windows(key, run, _has_job(), start=_start(handle), ended=_ended(handle),
                                                      member=_member(handle))
        except BaseException:
            _close(handle)
            raise
        if verdict == ownership.OWNED:
            return handle
        _close(handle)
    if verdict == ownership.GONE:
        return None
    raise NotOwned(what, [(key, reason)])


@contextlib.contextmanager
def open_all(keys, access, what):
    """{key: handle} of those of `keys` that still run, each opened and proven by `open_exact`, and
    open until the end of the block. NotOwned, before the block begins, when one is not proven."""
    handles, refusals = {}, []
    try:
        for key in dict.fromkeys(keys):
            try:
                handle = open_exact(key, access, what)
            except NotOwned as error:
                refusals += error.refusals
                continue
            if handle:
                handles[key] = handle
        if refusals:
            raise NotOwned(what, refusals)
        yield handles
    finally:
        for handle in handles.values():
            _close(handle)


def terminate_all(keys, code=1):
    """Ends every process of `keys`, or none (NotOwned). One that has ended is left out. Returns those
    that the system did not let end and that still run."""
    with open_all(keys, TERMINATE, "ending it") as handles:
        return [key for key, handle in handles.items() if not _terminate(handle, code) and not _ended(handle, 2000)]


def terminate(key, code=1):
    """Whether the process was ended: False when it had ended already or the system refused, NotOwned
    when it is not proven to be of this run. So for `suspend` and `resume`."""
    with open_all([key], TERMINATE, "ending it") as handles:
        return any([bool(_terminate(handle, code)) for handle in handles.values()])


def suspend(key):
    with open_all([key], SUSPEND_RESUME, "pausing it") as handles:
        return any([_suspend(handle) == 0 for handle in handles.values()])


def resume(key):
    with open_all([key], SUSPEND_RESUME, "continuing it") as handles:
        return any([_resume(handle) == 0 for handle in handles.values()])


# ---------------------------------------------------------------- files that others may remove

GENERIC_READ = 0x80000000
# FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
SHARE_ALL = 0x7
OPEN_EXISTING = 3
# A link is opened as itself, never followed.
OPEN_REPARSE_POINT = 0x00200000


def read_shared(path, limit, during=None):
    """At most `limit` + 1 bytes of the file `path`, read through a handle that lets others read,
    write, rename, and remove the file while it is open. Python's `open` lets nobody remove a file
    that it has open (sharing violation, 32), which keeps atc from removing a notice that a check
    reads (P1_NOTICE_REMOVAL_DESIGN.md 3.4 and 3.5). Removed meanwhile, the file goes at once and the
    reading goes on. `during` is called while the file is open (for tests). Raises OSError as `open`
    does: FileNotFoundError when it is gone, PermissionError for sharing violations and denials.

    Not even this keeps a directory free: Windows refuses to rename a directory while a file in it
    is open, whatever it shares."""
    handle = _create_file(path, GENERIC_READ, SHARE_ALL, None, OPEN_EXISTING, OPEN_REPARSE_POINT, None)
    if handle is None or handle == INVALID_HANDLE:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        descriptor = msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
    except BaseException:
        _close(handle)
        raise
    # From here on the descriptor owns the handle: closing it closes both.
    try:
        file = os.fdopen(descriptor, "rb")
    except BaseException:
        os.close(descriptor)
        raise
    with file:
        if during:
            during()
        return file.read(limit + 1)


# ---------------------------------------------------------------- standard handles (N-5)

def _read_pointer(process, address):
    value = ctypes.c_void_p()
    if not _read_memory(process, address, ctypes.byref(value), ctypes.sizeof(value), None):
        raise ctypes.WinError(ctypes.get_last_error())
    return value.value or 0


def _describe(handle):
    kind = {1: "file", 2: "char", 3: "pipe"}.get(_file_type(handle), "unknown")
    description = {"type": kind}
    if kind == "pipe":
        flags = D()
        if _pipe_info(handle, ctypes.byref(flags), None, None, None):
            description["end"] = "server" if flags.value & 1 else "client"
    status_block = (ctypes.c_size_t * 2)()
    mode = wintypes.ULONG()
    if _query_file(handle, status_block, ctypes.byref(mode), ctypes.sizeof(mode), 16) == 0:  # FileModeInformation
        synchronous = mode.value & 0x30
        description["io"] = "synchronous" if synchronous else "overlapped"
    return description


def standard_handles(key):
    """What the standard input, output, and error of process `key` are, and which are one object."""
    process = open_exact(key, QUERY | VM_READ | DUP_HANDLE, "looking into it")
    if not process:
        raise OSError("process %r has ended" % (key,))
    copies = []
    try:
        basic = BASIC_INFORMATION()
        if _query(process, 0, ctypes.byref(basic), ctypes.sizeof(basic), None) != 0:
            raise OSError("no basic information")
        parameters = _read_pointer(process, basic.peb + 0x20)
        result = {}
        for name, offset in (("stdin", 0x20), ("stdout", 0x28), ("stderr", 0x30)):
            remote = _read_pointer(process, parameters + offset)
            local = H()
            if not remote or not _duplicate(process, remote, _current(), ctypes.byref(local), 0, False, 2):
                result[name] = {"type": "none", "value": remote}
                copies.append(None)
                continue
            copies.append(local)
            result[name] = {"value": remote, **_describe(local)}
        if _same:
            for (left, right) in (("stdin", "stdout"), ("stdout", "stderr"), ("stdin", "stderr")):
                one, other = copies[["stdin", "stdout", "stderr"].index(left)], copies[["stdin", "stdout", "stderr"].index(right)]
                result["%s=%s" % (left, right)] = bool(one and other and _same(one, other))
        return result
    finally:
        for copy in copies:
            if copy:
                _close(copy)
        _close(process)
