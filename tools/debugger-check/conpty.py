"""A console window on Windows with one program in it, as a terminal has one for each of its tabs.
Closing it is what a closed tab does: Windows tells the programs in it and ends them a few seconds
later. The caller must be in the job of the run (`winproc.join_job`), which the program is then in as
well. Nothing here ends a process, by a number or a name.

Nothing is opened or started when this module is imported.
"""
import codecs
import ctypes
import re
import subprocess
import threading
import time
import unicodedata
from ctypes import wintypes

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

PSEUDOCONSOLE = 0x00020016
EXTENDED_STARTUPINFO = 0x00080000
UNICODE_ENVIRONMENT = 0x00000400
USE_STANDARD_HANDLES = 0x00000100
SIZE = 140, 45


class STARTUPINFOEX(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("reserved", wintypes.LPWSTR), ("desktop", wintypes.LPWSTR),
                ("title", wintypes.LPWSTR), ("numbers", wintypes.DWORD * 7), ("flags", wintypes.DWORD),
                ("show", wintypes.WORD), ("reserved_size", wintypes.WORD), ("reserved_bytes", ctypes.c_void_p),
                ("input", wintypes.HANDLE), ("output", wintypes.HANDLE), ("error", wintypes.HANDLE),
                ("attributes", ctypes.c_void_p)]


class PROCESS_INFORMATION(ctypes.Structure):
    _fields_ = [("process", wintypes.HANDLE), ("thread", wintypes.HANDLE), ("pid", wintypes.DWORD),
                ("tid", wintypes.DWORD)]


def _declare(name, result, *arguments):
    function = getattr(kernel32, name)
    function.restype, function.argtypes = result, arguments
    return function


_BOOL, _DWORD, _HANDLE, _POINTER = wintypes.BOOL, wintypes.DWORD, wintypes.HANDLE, ctypes.c_void_p
_create_pipe = _declare("CreatePipe", _BOOL, _POINTER, _POINTER, _POINTER, _DWORD)
_create_console = _declare("CreatePseudoConsole", ctypes.c_long, wintypes._COORD, _HANDLE, _HANDLE, _DWORD, _POINTER)
_close_console = _declare("ClosePseudoConsole", None, _HANDLE)
_make_list = _declare("InitializeProcThreadAttributeList", _BOOL, _POINTER, _DWORD, _DWORD, _POINTER)
_set_attribute = _declare("UpdateProcThreadAttribute", _BOOL, _POINTER, _DWORD, ctypes.c_size_t, _POINTER,
                          ctypes.c_size_t, _POINTER, _POINTER)
_create_process = _declare("CreateProcessW", _BOOL, wintypes.LPCWSTR, _POINTER, _POINTER, _POINTER, _BOOL, _DWORD,
                           _POINTER, wintypes.LPCWSTR, _POINTER, _POINTER)
_read = _declare("ReadFile", _BOOL, _HANDLE, _POINTER, _DWORD, _POINTER, _POINTER)
_write = _declare("WriteFile", _BOOL, _HANDLE, _POINTER, _DWORD, _POINTER, _POINTER)
_wait = _declare("WaitForSingleObject", _DWORD, _HANDLE, _DWORD)
_exit_code = _declare("GetExitCodeProcess", _BOOL, _HANDLE, _POINTER)
_close = _declare("CloseHandle", _BOOL, _HANDLE)


def _required(done):
    if not done:
        raise ctypes.WinError(ctypes.get_last_error())


def _pipe():
    reading, writing = wintypes.HANDLE(), wintypes.HANDLE()
    _required(_create_pipe(ctypes.byref(reading), ctypes.byref(writing), None, 0))
    return reading, writing


class Screen:
    """What a console window shows: the characters that its output puts there. Colors and the like are
    left out, and only what moves the cursor or removes characters is followed."""

    PART = re.compile(r"\x1b\[([?>=<]?)([\d;:]*)[ !\"$']*([@-~])|\x1b[\]P_^X][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()*+#%].|\x1b[^\[\]P_^X]|"
                      r"[\x00-\x1a\x1c-\x1f\x7f]|[^\x00-\x1f\x7f]+")

    def __init__(self, columns, rows):
        self.columns, self.count, self.lock = columns, rows, threading.Lock()
        self.cells, self.row, self.column, self.rest = self.blank(), 0, 0, ""
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")

    def blank(self):
        return [[" "] * self.columns for _ in range(self.count)]

    def rows(self):
        with self.lock:
            return ["".join(row).rstrip() for row in self.cells]

    def feed(self, data):
        with self.lock:
            text, at = self.rest + self.decoder.decode(data), 0
            while at < len(text):
                part = self.PART.match(text, at)
                if not part:  # The rest of it has not come yet.
                    break
                at = part.end()
                if part[3]:
                    if not part[1]:
                        self.command(part[3], [int(n or 0) for n in part[2].replace(":", ";").split(";")])
                elif part[0][0] >= " " and part[0] != "\x7f":
                    self.put(part[0])
                elif part[0] == "\r":
                    self.column = 0
                elif part[0] == "\n":
                    self.down()
                elif part[0] == "\b":
                    self.column = max(self.column - 1, 0)
            self.rest = text[at:]

    def down(self):
        if self.row + 1 < self.count:
            self.row += 1
        else:
            self.cells = self.cells[1:] + [[" "] * self.columns]

    def put(self, text):
        for character in text:
            width = 2 if unicodedata.east_asian_width(character) in "WF" else 1
            if self.column + width > self.columns:
                self.column = 0
                self.down()
            self.cells[self.row][self.column:self.column + width] = [character] + [""] * (width - 1)
            self.column += width

    def command(self, name, numbers):
        first = numbers[0]
        row, line, count = self.row, self.cells[self.row], max(first, 1)
        if name in "Hf":
            self.row, self.column = count - 1, max(numbers[1] if len(numbers) > 1 else 1, 1) - 1
        elif name in "ABCDEFGd":
            self.row = {"A": row - count, "F": row - count, "B": row + count, "E": row + count, "d": count - 1}.get(name, row)
            self.column = {"C": self.column + count, "D": self.column - count, "G": count - 1, "E": 0, "F": 0}.get(name, self.column)
        elif name == "J":
            for other in range(self.count):
                if first >= 2 or (other < row if first else other > row):
                    self.cells[other] = [" "] * self.columns
        if name in "JK" and first < 2 or name == "K":
            start, end = (self.column, self.columns) if first == 0 else (0, self.column + 1 if first == 1 else self.columns)
            line = self.cells[self.row]
            line[start:end] = [" "] * (min(end, self.columns) - start)
        elif name == "X":
            end = min(self.column + count, self.columns)
            line[self.column:end] = [" "] * (end - self.column)
        self.row, self.column = min(max(self.row, 0), self.count - 1), min(max(self.column, 0), self.columns)


class Console:
    """A console window that runs `arguments`. `pid` is the program, which this holds until the end, and
    `screen` is what the window shows."""

    def __init__(self, arguments, cwd, environment):
        console_input, self._input = _pipe()
        self._output, console_output = _pipe()
        self._console = wintypes.HANDLE()
        status = _create_console(wintypes._COORD(*SIZE), console_input, console_output, 0, ctypes.byref(self._console))
        _close(console_input), _close(console_output)
        if status != 0:
            raise OSError("no console: %#x" % (status & 0xFFFFFFFF))
        size = ctypes.c_size_t()
        _make_list(None, 1, 0, ctypes.byref(size))
        self._list = ctypes.create_string_buffer(size.value)
        _required(_make_list(self._list, 1, 0, ctypes.byref(size)))
        _required(_set_attribute(self._list, 0, PSEUDOCONSOLE, self._console, ctypes.sizeof(wintypes.HANDLE), None, None))
        startup = STARTUPINFOEX()
        startup.size = ctypes.sizeof(startup)
        startup.flags = USE_STANDARD_HANDLES  # None: the program gets those of the console, not of this run.
        startup.attributes = ctypes.addressof(self._list)
        variables = "".join("%s=%s\0" % item for item in sorted(environment.items(), key=lambda item: item[0].upper()))
        block = ctypes.create_unicode_buffer(variables + "\0")
        command = ctypes.create_unicode_buffer(subprocess.list2cmdline(arguments))
        made = PROCESS_INFORMATION()
        _required(_create_process(None, command, None, None, False, EXTENDED_STARTUPINFO | UNICODE_ENVIRONMENT, block,
                                  cwd, ctypes.byref(startup), ctypes.byref(made)))
        _close(made.thread)
        self.pid, self._process = made.pid, wintypes.HANDLE(made.process)
        self.screen = Screen(*SIZE)
        # What is written has to be read, or the program waits.
        threading.Thread(target=self._drain, daemon=True).start()

    def _drain(self):
        buffer, count = ctypes.create_string_buffer(65536), wintypes.DWORD()
        while _read(self._output, buffer, len(buffer), ctypes.byref(count), None) and count.value:
            self.screen.feed(buffer.raw[:count.value])

    def type(self, text):
        data, count = text.encode(), wintypes.DWORD()
        _required(_write(self._input, data, len(data), ctypes.byref(count), None))

    def close(self, limit=20):
        """Closes the window. Returns the seconds until the program had ended, and its exit code, or None
        when it still runs after `limit`."""
        closed = time.monotonic()
        console, self._console = self._console, None
        # Earlier versions of Windows return from it only once every program in the window has ended.
        threading.Thread(target=_close_console, args=(console,), daemon=True).start()
        if _wait(self._process, limit * 1000) != 0:
            return None
        code = wintypes.DWORD()
        _required(_exit_code(self._process, ctypes.byref(code)))
        return time.monotonic() - closed, code.value
