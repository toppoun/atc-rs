"""DBG0-M (macOS): the owner side (atc-rs stand-in) of the generation handshake and output sinks.

The owner creates the 0700 session directory, holds owner.lock (flock), and arms each generation
when a gen/<n>.request appears: it finishes the previous generation's readers, creates a fresh FIFO
pair for n (never reused), opens their read ends, then publishes gen/<n>.ready atomically.
Generation numbers are decided here, from the request, never from FIFO connections.
"""
import fcntl
import json
import os
import shutil
import threading
import time

from m_fifo import FifoReader, make_fifo, make_session_dir


class Owner:
    def __init__(self, session_dir, stdin_path, cwd, args=(), allow_restart=True, guard=False):
        self.dir = make_session_dir(session_dir)
        self.gen_dir = os.path.join(self.dir, "gen")
        os.mkdir(self.gen_dir, 0o700)
        self.input = os.path.join(self.dir, "input.bin")
        shutil.copyfile(stdin_path, self.input)  # the snapshot: later edits to the sample do not apply
        os.chmod(self.input, 0o600)
        self.cwd, self.args, self.allow_restart, self.guard = cwd, list(args), allow_restart, guard
        self.lock_fd = os.open(os.path.join(self.dir, "owner.lock"), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        fcntl.flock(self.lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        self.generations = {}  # n -> {"readers": (out, err), "armed_at": t, "result": {...}}
        self.current = 0
        self.stop = threading.Event()
        self.t0 = time.monotonic()
        self.log = []
        self.thread = threading.Thread(target=self._watch, daemon=True)
        self.thread.start()

    def _note(self, what):
        self.log.append((round(time.monotonic() - self.t0, 3), what))

    def _arm(self, n):
        if n != self.current + 1:
            self._note("gen %d requested out of order (current %d)" % (n, self.current))
        if self.current:
            self._finish(self.current)
        spec_path = os.path.join(self.gen_dir, "%d.ready" % n)
        if n > 1 and not self.allow_restart:
            spec = {"refuse": "Restart is not supported. Stop and start the debugger from atc again."}
        else:
            out = make_fifo(self.dir, "out-%d" % n)
            err = make_fifo(self.dir, "err-%d" % n)
            self.generations[n] = {"readers": (FifoReader(out, "out%d" % n), FifoReader(err, "err%d" % n))}
            spec = {"stdin": self.input, "stdout": out, "stderr": err, "cwd": self.cwd, "args": self.args, "guard": self.guard}
        tmp = spec_path + ".tmp"
        with open(tmp, "w") as f:
            json.dump(spec, f)
        os.rename(tmp, spec_path)
        self.current = n
        self._note("armed gen %d%s" % (n, " (refused)" if "refuse" in spec else ""))

    def _finish(self, n):
        g = self.generations.get(n)
        if g and "result" not in g:
            out, err = g["readers"]
            g["result"] = {"stdout": out.finish(), "stderr": err.finish()}
            for name in ("out-%d" % n, "err-%d" % n):
                os.unlink(os.path.join(self.dir, name))
            self._note("finished gen %d" % n)

    def _watch(self):
        while not self.stop.is_set():
            n = self.current + 1
            if os.path.exists(os.path.join(self.gen_dir, "%d.request" % n)):
                self._arm(n)
                continue
            time.sleep(0.01)

    def snapshot(self, n, stream=0):
        return self.generations[n]["readers"][stream].snapshot()

    def kill_lock(self):
        """Simulate the owner's death for the lock: release owner.lock (the kernel does this on exit)."""
        fcntl.flock(self.lock_fd, fcntl.LOCK_UN)

    def close(self):
        self.stop.set()
        self.thread.join(2)
        for n in list(self.generations):
            self._finish(n)
        started = {}
        for name in sorted(os.listdir(self.gen_dir)):
            if name.endswith(".started"):
                with open(os.path.join(self.gen_dir, name)) as f:
                    started[name] = json.load(f)
        os.close(self.lock_fd)
        return {"log": self.log, "started": started,
                "generations": {n: g.get("result") for n, g in self.generations.items()}}

    def remove(self):
        shutil.rmtree(self.dir)
