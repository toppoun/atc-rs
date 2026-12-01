"""Windows ConPTY console for driving the atc TUI. Standard library only.

Extracted from the Phase 8B probe. The child inherits os.environ with APPDATA and
XDG_CONFIG_HOME replaced by the per-run config directory.
"""
import codecs
import ctypes as C
from ctypes import wintypes as W
import os
from pathlib import Path
import re
import subprocess
import threading
import time

kernel = C.WinDLL("kernel32", use_last_error=True)
psapi = C.WinDLL("psapi", use_last_error=True)


def bind(library, name, types, result=W.BOOL):
    function = getattr(library, name)
    function.argtypes = types
    function.restype = result
    return function


class Coord(C.Structure):
    _fields_ = [("x", C.c_short), ("y", C.c_short)]


class StartupInfo(C.Structure):
    _fields_ = [
        ("cb", W.DWORD), ("reserved", W.LPWSTR), ("desktop", W.LPWSTR),
        ("title", W.LPWSTR), ("x", W.DWORD), ("y", W.DWORD),
        ("x_size", W.DWORD), ("y_size", W.DWORD), ("x_chars", W.DWORD),
        ("y_chars", W.DWORD), ("fill", W.DWORD), ("flags", W.DWORD),
        ("show", W.WORD), ("reserved_bytes", W.WORD), ("reserved_data", C.c_void_p),
        ("stdin", W.HANDLE), ("stdout", W.HANDLE), ("stderr", W.HANDLE),
    ]


class StartupInfoEx(C.Structure):
    _fields_ = [("base", StartupInfo), ("attributes", C.c_void_p)]


class ProcessInfo(C.Structure):
    _fields_ = [("process", W.HANDLE), ("thread", W.HANDLE), ("pid", W.DWORD), ("tid", W.DWORD)]


class Memory(C.Structure):
    _fields_ = [("size", W.DWORD), ("faults", W.DWORD)] + [
        (name, C.c_size_t) for name in (
            "peak_working", "working", "peak_paged", "paged",
            "peak_nonpaged", "nonpaged", "page_file", "peak_page_file", "private",
        )
    ]


pipe = bind(kernel, "CreatePipe", [C.POINTER(W.HANDLE), C.POINTER(W.HANDLE), C.c_void_p, W.DWORD])
close = bind(kernel, "CloseHandle", [W.HANDLE])
create_console = bind(kernel, "CreatePseudoConsole", [Coord, W.HANDLE, W.HANDLE, W.DWORD, C.POINTER(W.HANDLE)], C.c_long)
close_console = bind(kernel, "ClosePseudoConsole", [W.HANDLE], None)
init_attributes = bind(kernel, "InitializeProcThreadAttributeList", [C.c_void_p, W.DWORD, W.DWORD, C.POINTER(C.c_size_t)])
set_attribute = bind(kernel, "UpdateProcThreadAttribute", [C.c_void_p, W.DWORD, C.c_size_t, C.c_void_p, C.c_size_t, C.c_void_p, C.c_void_p])
drop_attributes = bind(kernel, "DeleteProcThreadAttributeList", [C.c_void_p], None)
spawn = bind(kernel, "CreateProcessW", [W.LPCWSTR, W.LPWSTR, C.c_void_p, C.c_void_p, W.BOOL, W.DWORD, C.c_void_p, W.LPCWSTR, C.POINTER(StartupInfoEx), C.POINTER(ProcessInfo)])
read_file = bind(kernel, "ReadFile", [W.HANDLE, C.c_void_p, W.DWORD, C.POINTER(W.DWORD), C.c_void_p])
write_file = bind(kernel, "WriteFile", [W.HANDLE, C.c_void_p, W.DWORD, C.POINTER(W.DWORD), C.c_void_p])
get_times = bind(kernel, "GetProcessTimes", [W.HANDLE] + [C.POINTER(W.FILETIME)] * 4)
get_handles = bind(kernel, "GetProcessHandleCount", [W.HANDLE, C.POINTER(W.DWORD)])
get_memory = bind(psapi, "GetProcessMemoryInfo", [W.HANDLE, C.POINTER(Memory), W.DWORD])
wait_exit = bind(kernel, "WaitForSingleObject", [W.HANDLE, W.DWORD], W.DWORD)
exit_code = bind(kernel, "GetExitCodeProcess", [W.HANDLE, C.POINTER(W.DWORD)])
terminate = bind(kernel, "TerminateProcess", [W.HANDLE, W.UINT])
ansi = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07")
token = re.compile(r"\x1b(?:\[([0-?]*)([ -/]*)([@-~])|\][^\x07]*\x07|[()][0-9A-Za-z]|.)|[^\x1b]+", re.S)


def check(value):
    if not value:
        raise C.WinError(C.get_last_error())


class Screen:
    def __init__(self):
        self.x = self.y = 0
        self.lines = [[" "] * 120 for _ in range(40)]
        self.decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
        self.pending = ""

    def apply(self, data):
        data = self.pending + self.decoder.decode(data)
        offset = 0
        while offset < len(data):
            match = token.match(data, offset)
            if not match:
                break
            chars = match[0]
            if chars in ("\x1b[", "\x1b]", "\x1b(", "\x1b)") or (
                chars.startswith("\x1b[") and not match[3]
            ):
                break
            offset = match.end()
            if chars.startswith("\x1b"):
                if match[3] and not (match[1] or "").startswith(("?", ">", "=")):
                    params = [int(p) if p.isdecimal() else 0 for p in match[1].split(";")]
                    self.csi(match[3], params)
                continue
            for char in chars:
                if char == "\r":
                    self.x = 0
                elif char == "\n":
                    self.y = min(self.y + 1, 39)
                elif char == "\b":
                    self.x = max(self.x - 1, 0)
                elif char >= " " and char != "\x7f":
                    if self.x == 120:
                        self.x, self.y = 0, min(self.y + 1, 39)
                    self.lines[self.y][self.x] = char
                    self.x += 1
        self.pending = data[offset:]

    def csi(self, command, params):
        first = params[0] or 1
        if command in ("H", "f"):
            self.y = min(39, first - 1)
            self.x = min(119, (params[1] or 1) - 1 if len(params) > 1 else 0)
        elif command in ("A", "F"):
            self.y = max(0, self.y - first)
            if command == "F":
                self.x = 0
        elif command in ("B", "E"):
            self.y = min(39, self.y + first)
            if command == "E":
                self.x = 0
        elif command == "C":
            self.x = min(119, self.x + first)
        elif command == "D":
            self.x = max(0, self.x - first)
        elif command in ("G", "\x60"):
            self.x = min(119, first - 1)
        elif command == "d":
            self.y = min(39, first - 1)
        elif command in ("K", "X"):
            start = 0 if command == "K" and params[0] in (1, 2) else self.x
            stop = min(120, self.x + first) if command == "X" else (
                self.x + 1 if params[0] == 1 else 120
            )
            self.lines[self.y][start:stop] = [" "] * (stop - start)
        elif command == "J":
            if params[0] in (2, 3):
                self.lines = [[" "] * 120 for _ in range(40)]
            elif params[0] == 0:
                self.lines[self.y][self.x:] = [" "] * (120 - self.x)
                for index in range(self.y+1, 40):
                    self.lines[index] = [" "] * 120
        elif command in ("@", "P"):
            row = self.lines[self.y]
            if command == "@":
                row[self.x:self.x] = [" "] * first
                del row[120:]
            else:
                del row[self.x:self.x + first]
                row.extend([" "] * (120 - len(row)))

    def text(self):
        return "\n".join("".join(line) for line in self.lines)


class Console:
    def __init__(self, binary, arguments, cwd, config):
        input_read, self.input, self.output, output_write = (W.HANDLE() for _ in range(4))
        check(pipe(C.byref(input_read), C.byref(self.input), None, 0))
        check(pipe(C.byref(self.output), C.byref(output_write), None, 0))
        self.console = W.HANDLE()
        result = create_console(Coord(120, 40), input_read, output_write, 0, C.byref(self.console))
        close(input_read)
        close(output_write)
        if result:
            raise OSError(f"CreatePseudoConsole returned {result:#x}")
        startup = StartupInfoEx()
        startup.base.cb = C.sizeof(startup)
        size = C.c_size_t()
        init_attributes(None, 1, 0, C.byref(size))
        attrs = C.create_string_buffer(size.value)
        check(init_attributes(attrs, 1, 0, C.byref(size)))
        startup.attributes = C.addressof(attrs)
        check(set_attribute(attrs, 0, 0x20016, self.console, C.sizeof(W.HANDLE), None, None))
        env = dict(os.environ, APPDATA=str(config), XDG_CONFIG_HOME=str(config))
        environment = C.create_unicode_buffer("\0".join(f"{k}={v}" for k, v in sorted(env.items())) + "\0\0")
        command = C.create_unicode_buffer(subprocess.list2cmdline([str(binary), *arguments]))
        self.info = ProcessInfo()
        try:
            check(spawn(str(binary), command, None, None, False, 0x80000 | 0x400,
                        environment, str(cwd), C.byref(startup), C.byref(self.info)))
        finally:
            drop_attributes(attrs)
        close(self.info.thread)
        self.data = bytearray()
        self.screen = Screen()
        self.changed = threading.Condition()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        block = C.create_string_buffer(16384)
        length = W.DWORD()
        while read_file(self.output, block, C.sizeof(block), C.byref(length), None) and length.value:
            with self.changed:
                self.screen.apply(block.raw[:length.value])
                self.data.extend(block.raw[:length.value])
                self.changed.notify_all()

    def text(self, start=0):
        return ansi.sub(b"", bytes(self.data[start:])).decode("utf-8", errors="replace")

    def wait(self, expected, start=0, timeout=12):
        with self.changed:
            deadline = time.perf_counter() + timeout
            while True:
                if len(self.data) > start and expected.replace(" ", "") in self.screen.text().replace(" ", ""):
                    return time.perf_counter()
                remaining = deadline - time.perf_counter()
                if remaining <= 0:
                    raise RuntimeError(f"timed out for {expected!r}: {self.screen.text()!r}")
                self.changed.wait(min(0.1, remaining))

    def send(self, data):
        length = W.DWORD()
        check(write_file(self.input, data, len(data), C.byref(length), None))
        assert length.value == len(data)

    def stats(self, threads=False):
        handle = self.info.process
        memory = Memory()
        memory.size = C.sizeof(memory)
        handles = W.DWORD()
        times = [W.FILETIME() for _ in range(4)]
        check(get_memory(handle, C.byref(memory), memory.size))
        check(get_handles(handle, C.byref(handles)))
        check(get_times(handle, *(C.byref(t) for t in times)))
        cpu = sum((t.dwHighDateTime << 32) + t.dwLowDateTime for t in times[2:]) / 1e7
        values = dict(at=time.perf_counter(), cpu=cpu, handles=handles.value,
                      private=memory.private, working=memory.working,
                      peak_working=memory.peak_working, peak_commit=memory.peak_page_file)
        if threads:
            cmd = f"(Get-Process -Id {self.info.pid}).Threads.Count"
            values["threads"] = int(subprocess.check_output(["powershell", "-NoProfile", "-Command", cmd], text=True))
        return values

    def end(self, assert_success):
        if wait_exit(self.info.process, 5000 if assert_success else 0) != 0:
            terminate(self.info.process, 1)
            wait_exit(self.info.process, 3000)
        code = W.DWORD()
        check(exit_code(self.info.process, C.byref(code)))
        close(self.input)
        close_console(self.console)
        self.reader.join(timeout=4)
        close(self.output)
        close(self.info.process)
        if assert_success:
            assert code.value == 0, self.text()[-3500:]
        return code.value


class ThreadEntry(C.Structure):
    _fields_ = [(name, W.DWORD) for name in ("size", "usage", "id", "owner")] + [
        ("priority", W.LONG), ("delta", W.LONG), ("flags", W.DWORD)]


snapshot = bind(kernel, "CreateToolhelp32Snapshot", [W.DWORD, W.DWORD], W.HANDLE)
first_thread = bind(kernel, "Thread32First", [W.HANDLE, C.POINTER(ThreadEntry)])
next_thread = bind(kernel, "Thread32Next", [W.HANDLE, C.POINTER(ThreadEntry)])


def thread_count(pid):
    handle = snapshot(4, 0)
    if handle == C.c_void_p(-1).value:
        raise C.WinError(C.get_last_error())
    try:
        entry = ThreadEntry(C.sizeof(ThreadEntry))
        found = first_thread(handle, C.byref(entry))
        count = 0
        while found:
            count += entry.owner == pid
            found = next_thread(handle, C.byref(entry))
        return count
    finally:
        close(handle)


def stats(console):
    """Handles, CPU seconds, memory and thread count of the child process."""
    values = console.stats()
    values["threads"] = thread_count(console.info.pid)
    return values


def save(path, text, atomic=False):
    """Write a source like an editor. Atomic saves replace through a temporary file."""
    start = time.perf_counter()
    if atomic:
        temporary = path.with_name("pending-save.tmp")
        temporary.write_text(text, encoding="utf-8")
        os.replace(temporary, path)
    else:
        path.write_text(text, encoding="utf-8")
    return start
