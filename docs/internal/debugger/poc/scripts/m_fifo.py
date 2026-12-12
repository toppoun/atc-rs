"""DBG0-M (macOS): FIFO reader used as the stdout/stderr sink, and its standalone checks.

Usage: python3 -I -B m_fifo.py <work_dir> selftest
The reader keeps reading after the cap, keeps the first CAP bytes, drops the rest and records how
many bytes it dropped. It never stops reading because of the cap (the debuggee must not block).

macOS behaviour this relies on (measured by `selftest`, see MACOS_POC_RESULTS.md):
- open(O_RDONLY | O_NONBLOCK) on a FIFO succeeds without a writer; read() then returns 0.
- While a writer is connected and no data is pending, read() fails with EAGAIN.
- select() reports the read end readable for data and for EOF after the last writer closed;
  poll() and kqueue EVFILT_READ do not report the EOF of a FIFO. Before the first writer
  connects, none of them reports anything, so the connection itself is detected by a periodic
  non-blocking read (EAGAIN = connected).
"""
import errno
import json
import os
import resource
import select
import stat
import sys
import threading
import time

CAP = 8 * 1024 * 1024
PROBE = 0.02  # seconds between connection probes before the first writer


def make_session_dir(path):
    """Create a fresh 0700 directory owned by us; refuse an existing path or a symlink."""
    os.mkdir(path, 0o700)  # fails with EEXIST: never reuse a directory
    st = os.lstat(path)
    if not stat.S_ISDIR(st.st_mode) or st.st_uid != os.getuid():
        raise RuntimeError("session dir is not ours")
    if stat.S_IMODE(st.st_mode) & 0o077:
        os.chmod(path, 0o700)  # umask can only remove bits; keep the explicit check anyway
    return path


def make_fifo(session_dir, label):
    path = os.path.join(session_dir, label)
    os.mkfifo(path, 0o600)  # fails with EEXIST: never reuse a FIFO
    st = os.lstat(path)
    if not stat.S_ISFIFO(st.st_mode) or st.st_uid != os.getuid() or stat.S_IMODE(st.st_mode) != 0o600:
        raise RuntimeError("unexpected fifo %s mode %o" % (path, st.st_mode))
    return path


class FifoReader:
    """Opens the read end at once (non-blocking), then reads on its own thread until cancelled."""

    def __init__(self, path, name, cap=CAP):
        self.path, self.name, self.cap = path, name, cap
        expected = os.lstat(path)
        self.fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW | os.O_CLOEXEC)
        st = os.fstat(self.fd)
        if not stat.S_ISFIFO(st.st_mode) or (st.st_dev, st.st_ino) != (expected.st_dev, expected.st_ino):
            os.close(self.fd)
            raise RuntimeError("fifo was replaced before open")
        self.cancel_r, self.cancel_w = os.pipe()
        self.buf = bytearray()
        self.total = 0
        self.dropped = 0
        self.events = []  # (t, "connected" | "eof" | "cancelled")
        self.t0 = time.monotonic()
        self.connected = False
        self.lock = threading.Lock()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _mark(self, what):
        self.events.append((round(time.monotonic() - self.t0, 4), what))

    def _take(self, data):
        with self.lock:
            self.total += len(data)
            room = self.cap - len(self.buf)
            if room > 0:
                self.buf += data[:room]
            self.dropped += max(0, len(data) - max(room, 0))

    def _drain(self):
        """Read until EAGAIN or EOF. Returns 'again' or 'eof'."""
        while True:
            try:
                data = os.read(self.fd, 1 << 16)
            except OSError as e:
                if e.errno == errno.EAGAIN:
                    if not self.connected:
                        self.connected = True
                        self._mark("connected")
                    return "again"
                raise
            if not data:
                return "eof"
            if not self.connected:
                self.connected = True
                self._mark("connected")
            self._take(data)

    def _run(self):
        while True:
            timeout = None if self.connected else PROBE
            ready, _, _ = select.select([self.fd, self.cancel_r], [], [], timeout)
            if self.cancel_r in ready:
                self._drain() if self.connected else None
                self._mark("cancelled")
                return
            state = self._drain()
            if state == "eof" and self.connected:
                self._mark("eof")
                # A later writer (for example a restarted debuggee on the same path) reconnects.
                self.connected = False

    def snapshot(self):
        with self.lock:
            return bytes(self.buf).decode("utf-8", "replace")[-300:]

    def finish(self, preview=200):
        if getattr(self, "_result", None) is not None:
            return self._result
        os.write(self.cancel_w, b"x")
        self.thread.join(5)
        os.close(self.fd)
        os.close(self.cancel_r)
        os.close(self.cancel_w)
        with self.lock:
            self._result = {
                "total": self.total, "kept": len(self.buf), "dropped": self.dropped,
                "truncated": self.dropped > 0, "events": self.events,
                "head": bytes(self.buf[:preview]).decode("utf-8", "replace"),
            }
            return self._result


def maxrss_mib():
    return round(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / (1024 * 1024), 1)


# ---------------------------------------------------------------- selftest (no debugger)

def selftest(work):
    r = {}
    old = os.umask(0o022)
    base = os.path.join(work, "fifo-selftest-%d" % os.getpid())
    sd = make_session_dir(base)
    r["session_dir_mode"] = oct(stat.S_IMODE(os.lstat(sd).st_mode))
    for mask in (0o000, 0o022, 0o077, 0o277):
        os.umask(mask)
        p = os.path.join(sd, "umask-%03o" % mask)
        os.mkfifo(p, 0o600)
        r["fifo_mode_umask_%03o" % mask] = oct(stat.S_IMODE(os.lstat(p).st_mode))
        os.unlink(p)
    os.umask(0o022)
    try:
        make_fifo(sd, "out")
        make_fifo(sd, "out")
        r["reuse_existing_fifo"] = "allowed"
    except FileExistsError:
        r["reuse_existing_fifo"] = "EEXIST (refused)"
    try:
        make_session_dir(base)
        r["reuse_session_dir"] = "allowed"
    except FileExistsError:
        r["reuse_session_dir"] = "EEXIST (refused)"
    # writer before reader
    p = os.path.join(sd, "out")
    try:
        os.close(os.open(p, os.O_WRONLY | os.O_NONBLOCK))
        r["writer_first_nonblocking"] = "opened"
    except OSError as e:
        r["writer_first_nonblocking"] = errno.errorcode[e.errno]
    # reader first, writer later, data, EOF, reconnect
    rd = FifoReader(p, "t")
    time.sleep(0.1)
    w = os.open(p, os.O_WRONLY)
    time.sleep(0.1)
    os.write(w, b"hello\n")
    os.close(w)
    time.sleep(0.1)
    w = os.open(p, os.O_WRONLY)
    os.write(w, b"again\n")
    os.close(w)
    time.sleep(0.1)
    r["reader_first"] = rd.finish()
    # cancel while waiting for a writer that never comes
    p2 = make_fifo(sd, "never")
    rd = FifoReader(p2, "t")
    t = time.monotonic()
    res = rd.finish()
    r["cancel_without_writer"] = {"ms": round((time.monotonic() - t) * 1000, 2), "events": res["events"]}
    # cancel while connected and idle (like a debuggee stopped at a breakpoint)
    p3 = make_fifo(sd, "idle")
    rd = FifoReader(p3, "t")
    w = os.open(p3, os.O_WRONLY)
    time.sleep(0.1)
    t = time.monotonic()
    res = rd.finish()
    r["cancel_connected_idle"] = {"ms": round((time.monotonic() - t) * 1000, 2), "events": res["events"]}
    try:
        os.write(w, b"x")
        r["write_after_reader_gone"] = "ok"
    except BrokenPipeError:
        r["write_after_reader_gone"] = "EPIPE (SIGPIPE ignored by Python)"
    os.close(w)
    # symlink in place of the fifo: O_NOFOLLOW refuses it
    target = os.path.join(sd, "elsewhere")
    os.mkfifo(target, 0o600)
    link = os.path.join(sd, "link")
    os.symlink(target, link)
    try:
        os.open(link, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        r["symlink_open"] = "followed"
    except OSError as e:
        r["symlink_open"] = errno.errorcode[e.errno]
    # unlink while open: the open end keeps working, the path is gone
    p4 = make_fifo(sd, "unlinked")
    rd = FifoReader(p4, "t")
    w = os.open(p4, os.O_WRONLY)
    os.unlink(p4)
    os.write(w, b"after unlink\n")
    os.close(w)
    time.sleep(0.1)
    r["unlink_while_open"] = {"path_exists": os.path.exists(p4), "read": rd.finish()["head"]}
    # big write: keeps reading after the cap
    p5 = make_fifo(sd, "big")
    rd = FifoReader(p5, "t")
    w = os.open(p5, os.O_WRONLY)
    chunk = b"z" * (1 << 20)
    t = time.monotonic()
    for _ in range(24):
        os.write(w, chunk)
    os.close(w)
    time.sleep(0.2)
    res = rd.finish(preview=0)
    r["big_24mib"] = {k: res[k] for k in ("total", "kept", "dropped", "truncated")}
    r["big_24mib"]["seconds"] = round(time.monotonic() - t, 3)
    r["maxrss_mib"] = maxrss_mib()
    os.umask(old)
    for name in os.listdir(sd):
        os.unlink(os.path.join(sd, name))
    os.rmdir(sd)
    r["cleanup"] = not os.path.exists(sd)
    return r


if __name__ == "__main__":
    work = os.path.abspath(sys.argv[1])
    if sys.argv[2:] == ["selftest"]:
        print(json.dumps(selftest(work), indent=1))
