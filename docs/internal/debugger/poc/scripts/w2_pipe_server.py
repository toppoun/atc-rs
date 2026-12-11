"""DBG0-W2: an owner-side named pipe reader for a debuggee's stdout/stderr (Windows only).

The reader keeps reading after its retention limit, drops the excess, and records truncation,
so a debuggee never blocks on a full pipe. Connect and read are overlapped and can be
cancelled. The pipe gets an explicit DACL for the current user only, accepts one instance
(FILE_FLAG_FIRST_PIPE_INSTANCE), and rejects remote clients.
Investigation material only; not product code.
"""
import ctypes
import ctypes.wintypes as wt
import threading
import time

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
adv = ctypes.WinDLL("advapi32", use_last_error=True)

PIPE_ACCESS_INBOUND = 0x00000001
FILE_FLAG_OVERLAPPED = 0x40000000
FILE_FLAG_FIRST_PIPE_INSTANCE = 0x00080000
PIPE_TYPE_BYTE = 0
PIPE_READMODE_BYTE = 0
PIPE_WAIT = 0
PIPE_REJECT_REMOTE_CLIENTS = 0x00000008
INFINITE = 0xFFFFFFFF
WAIT_OBJECT_0 = 0
ERROR_IO_PENDING = 997
ERROR_PIPE_CONNECTED = 535
ERROR_BROKEN_PIPE = 109
ERROR_OPERATION_ABORTED = 995
ERROR_MORE_DATA = 234
SE_KERNEL_OBJECT = 6
OWNER_SECURITY_INFORMATION = 0x1
DACL_SECURITY_INFORMATION = 0x4
SDDL_REVISION_1 = 1
TOKEN_QUERY = 0x0008
TOKEN_USER = 1
INVALID_HANDLE_VALUE = wt.HANDLE(-1).value


class OVERLAPPED(ctypes.Structure):
    _fields_ = [
        ("Internal", ctypes.c_void_p),
        ("InternalHigh", ctypes.c_void_p),
        ("Offset", wt.DWORD),
        ("OffsetHigh", wt.DWORD),
        ("hEvent", wt.HANDLE),
    ]


class SECURITY_ATTRIBUTES(ctypes.Structure):
    _fields_ = [("nLength", wt.DWORD), ("lpSecurityDescriptor", ctypes.c_void_p), ("bInheritHandle", wt.BOOL)]


k32.CreateNamedPipeW.restype = wt.HANDLE
k32.CreateNamedPipeW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, wt.DWORD, ctypes.POINTER(SECURITY_ATTRIBUTES)]
k32.ConnectNamedPipe.argtypes = [wt.HANDLE, ctypes.POINTER(OVERLAPPED)]
k32.ReadFile.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD), ctypes.POINTER(OVERLAPPED)]
k32.GetOverlappedResult.argtypes = [wt.HANDLE, ctypes.POINTER(OVERLAPPED), ctypes.POINTER(wt.DWORD), wt.BOOL]
k32.CancelIoEx.argtypes = [wt.HANDLE, ctypes.POINTER(OVERLAPPED)]
k32.CreateEventW.restype = wt.HANDLE
k32.CreateEventW.argtypes = [ctypes.c_void_p, wt.BOOL, wt.BOOL, wt.LPCWSTR]
k32.SetEvent.argtypes = [wt.HANDLE]
k32.ResetEvent.argtypes = [wt.HANDLE]
k32.WaitForMultipleObjects.argtypes = [wt.DWORD, ctypes.POINTER(wt.HANDLE), wt.BOOL, wt.DWORD]
k32.CloseHandle.argtypes = [wt.HANDLE]
k32.GetNamedPipeClientProcessId.argtypes = [wt.HANDLE, ctypes.POINTER(wt.ULONG)]
k32.GetCurrentProcess.restype = wt.HANDLE
k32.LocalFree.argtypes = [ctypes.c_void_p]
adv.ConvertStringSecurityDescriptorToSecurityDescriptorW.argtypes = [wt.LPCWSTR, wt.DWORD, ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(wt.ULONG)]
adv.ConvertSecurityDescriptorToStringSecurityDescriptorW.argtypes = [ctypes.c_void_p, wt.DWORD, wt.DWORD, ctypes.POINTER(wt.LPWSTR), ctypes.POINTER(wt.ULONG)]
adv.GetSecurityInfo.argtypes = [wt.HANDLE, ctypes.c_int, wt.DWORD, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
adv.OpenProcessToken.argtypes = [wt.HANDLE, wt.DWORD, ctypes.POINTER(wt.HANDLE)]
adv.GetTokenInformation.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD)]
adv.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(wt.LPWSTR)]


def _check(ok, what):
    if not ok:
        raise ctypes.WinError(ctypes.get_last_error(), what)


def current_user_sid():
    token = wt.HANDLE()
    _check(adv.OpenProcessToken(k32.GetCurrentProcess(), TOKEN_QUERY, ctypes.byref(token)), "OpenProcessToken")
    try:
        size = wt.DWORD()
        adv.GetTokenInformation(token, TOKEN_USER, None, 0, ctypes.byref(size))
        buf = ctypes.create_string_buffer(size.value)
        _check(adv.GetTokenInformation(token, TOKEN_USER, buf, size, ctypes.byref(size)), "GetTokenInformation")
        sid_ptr = ctypes.cast(buf, ctypes.POINTER(ctypes.c_void_p))[0]  # TOKEN_USER.User.Sid
        text = wt.LPWSTR()
        _check(adv.ConvertSidToStringSidW(sid_ptr, ctypes.byref(text)), "ConvertSidToStringSid")
        value = text.value
        k32.LocalFree(text)
        return value
    finally:
        k32.CloseHandle(token)


def handle_sddl(handle):
    sd = ctypes.c_void_p()
    rc = adv.GetSecurityInfo(handle, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                             None, None, None, None, ctypes.byref(sd))
    if rc != 0:
        return "GetSecurityInfo error %d" % rc
    text = wt.LPWSTR()
    _check(adv.ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, ctypes.byref(text), None), "ConvertSD")
    value = text.value
    k32.LocalFree(text)
    k32.LocalFree(sd)
    return value


class PipeReader:
    """One inbound pipe instance, connected once, read until EOF or cancel."""

    def __init__(self, name, limit, secure=True, first_instance=True, start=True):
        self.name = name
        self.limit = limit
        self.retained = bytearray()
        self.total = 0
        self.dropped = 0
        self.events = []
        self.client_pid = None
        self.done = threading.Event()
        self._cancel = k32.CreateEventW(None, True, False, None)
        sa_ptr = None
        self._sd = None
        if secure:
            sddl = "D:P(A;;GA;;;%s)" % current_user_sid()
            sd = ctypes.c_void_p()
            _check(adv.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, SDDL_REVISION_1, ctypes.byref(sd), None), "ConvertSDDL")
            self._sd = sd
            sa = SECURITY_ATTRIBUTES(ctypes.sizeof(SECURITY_ATTRIBUTES), sd, False)
            self._sa = sa
            sa_ptr = ctypes.byref(sa)
        open_mode = PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | (FILE_FLAG_FIRST_PIPE_INSTANCE if first_instance else 0)
        pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS
        handle = k32.CreateNamedPipeW(name, open_mode, pipe_mode, 1, 64 * 1024, 64 * 1024, 0, sa_ptr)
        if handle == INVALID_HANDLE_VALUE:
            raise ctypes.WinError(ctypes.get_last_error(), "CreateNamedPipe " + name)
        self.handle = handle
        self.sddl = handle_sddl(handle)
        self.thread = threading.Thread(target=self._run, daemon=True)
        if start:
            self.thread.start()

    @property
    def truncated(self):
        return self.dropped > 0

    def cancel(self):
        k32.SetEvent(self._cancel)

    def _wait(self, ov):
        handles = (wt.HANDLE * 2)(ov.hEvent, self._cancel)
        index = k32.WaitForMultipleObjects(2, handles, False, INFINITE)
        n = wt.DWORD()
        if index == WAIT_OBJECT_0 + 1:
            k32.CancelIoEx(self.handle, ctypes.byref(ov))
            k32.GetOverlappedResult(self.handle, ctypes.byref(ov), ctypes.byref(n), True)
            return None, ERROR_OPERATION_ABORTED
        ok = k32.GetOverlappedResult(self.handle, ctypes.byref(ov), ctypes.byref(n), False)
        return n.value, (0 if ok else ctypes.get_last_error())

    def _run(self):
        ov = OVERLAPPED()
        ov.hEvent = k32.CreateEventW(None, True, False, None)
        try:
            ok = k32.ConnectNamedPipe(self.handle, ctypes.byref(ov))
            err = 0 if ok else ctypes.get_last_error()
            if err == ERROR_IO_PENDING:
                _, err = self._wait(ov)
            if err not in (0, ERROR_PIPE_CONNECTED):
                self.events.append(("connect-ended", err, time.monotonic()))
                return
            pid = wt.ULONG()
            if k32.GetNamedPipeClientProcessId(self.handle, ctypes.byref(pid)):
                self.client_pid = pid.value
            self.events.append(("connected", self.client_pid, time.monotonic()))
            buf = ctypes.create_string_buffer(64 * 1024)
            while True:
                k32.ResetEvent(ov.hEvent)
                n = wt.DWORD()
                ok = k32.ReadFile(self.handle, buf, len(buf), ctypes.byref(n), ctypes.byref(ov))
                err = 0 if ok else ctypes.get_last_error()
                if err == ERROR_IO_PENDING:
                    count, err = self._wait(ov)
                else:
                    count = n.value
                if err in (0, ERROR_MORE_DATA) and count:
                    self.total += count
                    keep = max(0, min(count, self.limit - len(self.retained)))
                    self.retained += buf.raw[:keep]
                    self.dropped += count - keep
                    continue
                self.events.append(("read-ended", err, time.monotonic()))
                return
        finally:
            k32.CloseHandle(ov.hEvent)
            self.done.set()

    def close(self):
        self.cancel()
        if self.thread.is_alive():
            self.thread.join(5)
        k32.CloseHandle(self.handle)
        k32.CloseHandle(self._cancel)
        if self._sd:
            k32.LocalFree(self._sd)


def default_pipe_sddl(name):
    """SDDL of a pipe created with lpSecurityAttributes = NULL (for comparison only)."""
    handle = k32.CreateNamedPipeW(name, PIPE_ACCESS_INBOUND, 0, 1, 4096, 4096, 0, None)
    try:
        return handle_sddl(handle)
    finally:
        k32.CloseHandle(handle)
