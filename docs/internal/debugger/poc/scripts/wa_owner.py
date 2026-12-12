"""DBG1-WA (Windows): the owner (atc-rs stand-in) of a session whose adapter is made anew for every Restart.

It creates one job per adapter before anything runs in it and keeps the handle, so it can confirm the end
of every process without the host. Generations, streams and programs are tied together by the files in
gen/ and by process handles, never by pipe connections, DAP events or a count of restarts.

As a module: Owner. As a program (an owner to kill):
  python -I -B -u wa_owner.py serve <session_dir> <stdin_file>
"""
import json
import os
import shutil
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wa_win as win  # noqa: E402
from w2_pipe_server import PipeReader  # noqa: E402

LIMIT = 8 * 1024 * 1024


class Owner:
    def __init__(self, session, stdin, fault=None):
        """fault: no-stdin, no-stderr, silent-go (no permission), silent-2 (generation 2 is not answered)."""
        self.dir, self.fault = session, fault
        for name in ("adapters", "gen", "program"):
            os.makedirs(os.path.join(session, name))
        self.input = os.path.join(session, "input")
        if fault != "no-stdin":
            shutil.copyfile(stdin, self.input)
        # The extension writes the launch configuration once, so the names cannot contain the generation.
        self.pipes = r"\\.\pipe\atc-dbg-%s" % uuid.uuid4().hex
        self.lock = win.Lock(os.path.join(session, "owner.lock"))
        self.generations, self.log, self.t0 = {}, [], win.now()
        self.held = []
        self.stopping = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def arguments(self, prefix=""):
        return '%s< "%s" > %s-out 2> %s-err' % (prefix and prefix + " ", self.input, self.pipes, self.pipes)

    def hold_files(self):
        """Nobody can change or remove the input and the program while these handles are open."""
        for path in (self.input, os.path.join(self.dir, "program", "main.exe")):
            self.held.append(win.open_handle(path, access=0x80000000, share=1))

    def note(self, what):
        self.log.append((round(win.now() - self.t0, 3), what))

    def file(self, *parts):
        return os.path.join(self.dir, *parts)

    def records(self, adapter):
        return {kind: win.read(self.file("adapters", "%d.%s.json" % (adapter, kind))) for kind in ("started", "process", "end", "result")}

    def _run(self):
        n = 0
        while not self.stopping.is_set():
            request = win.read(self.file("gen", "%d.request.json" % (n + 1)))
            if request:
                n += 1
                self._prepare(n, request)
            g = self.generations.get(n)
            if g and g["job"] and g["program"] is None:
                launched = win.read(self.file("gen", "%d.launched.json" % n))
                if launched and launched["nonce"] == g["nonce"]:
                    self._launched(n, g, launched)
            if g and g["program"] and g["exit"] is None and not g["program"].alive():
                g["exit"], g["exit_t"] = g["program"].exit_code(), win.now()
                self.note("program of run %d ended with %d" % (n, g["exit"]))
            time.sleep(0.005)

    def _prepare(self, n, request):
        previous = self.generations.get(n - 1)
        if previous:
            self._expire(n - 1, previous)
        g = self.generations[n] = {"adapter": request["adapter"], "nonce": request["nonce"], "job": None, "readers": [], "program": None, "exit": None}
        if self.fault == "silent-2" and n == 2:
            return self.note("run 2 was requested and not answered")
        names = [self.pipes + "-out"] + ([] if self.fault == "no-stderr" else [self.pipes + "-err"])
        g["readers"] = [PipeReader(name, LIMIT) for name in names]
        g["job"] = win.Job.create(r"Local\atc-dbg-%s-%d" % (os.path.basename(self.dir), request["adapter"]))
        win.publish(self.file("gen", "%d.ready.json" % n), {"nonce": g["nonce"], "job": g["job"].name, "t": win.now()})
        self.note("run %d prepared for adapter %d" % (n, request["adapter"]))

    def _expire(self, n, g):
        """Logical expiry (its readers are closed) and physical end (its job is empty) are separate facts."""
        for reader in g["readers"]:
            reader.done.wait(0.2 if reader.client_pid else 0)
            reader.close()
        g["closed"] = True
        before = g["job"].active()
        g["job"].terminate(7)
        waited = g["job"].wait_gone(5)
        self.note("run %d expired; its job had %d process(es) and they were gone after %s ms" % (n, before, waited and round(waited * 1000, 1)))

    def _connected(self, g):
        # Connected and closed again before main: GDB could not open another target and gave up on all.
        return len(g["readers"]) == 2 and all(r.client_pid is not None and not r.done.is_set() for r in g["readers"])

    def _launched(self, n, g, launched):
        try:
            g["program"] = win.Process(launched["pid"])
            g["in_job"] = g["job"].has(g["program"].handle)
        except OSError as error:
            return self.note("the program of run %d could not be opened: %s" % (n, error))
        g["launched_t"] = launched["t"]
        proceed = bool(win.wait_for(lambda: self._connected(g), 1)) and g["in_job"] and self.fault != "silent-go"
        g["connected_after_launch_ms"] = round((win.now() - launched["t"]) * 1000, 1)
        g["active"] = proceed
        if self.fault != "silent-go":
            win.publish(self.file("gen", "%d.go.json" % n), {"nonce": g["nonce"], "proceed": proceed, "t": win.now()})
        self.note("run %d %s" % (n, "may run" if proceed else "may not run"))

    def output(self, n):
        return [bytes(r.retained).decode(errors="replace").replace("\r\n", "\n") for r in self.generations[n]["readers"]]

    def confirm(self, n, seconds=10, end=True):
        """Ends what is left of a run and tells whether nothing runs any more. Needs no record of the host."""
        g = self.generations[n]
        if not g["job"]:
            return {"left": 0}
        left = g["job"].active()
        if end and left:
            g["job"].terminate(7)
        waited = g["job"].wait_gone(seconds)
        return {"left": left, "gone": waited is not None, "ms": waited and round(waited * 1000, 1)}

    def release(self):
        """The forced end: the host sees the released lock; the job is ended without the host as well."""
        self.lock.close()

    def close(self):
        self.stopping.set()
        self.thread.join(15)
        self.lock.close()
        for g in self.generations.values():
            if g["job"]:
                g["job"].terminate(7)
                g["job"].wait_gone(5)
                g["job"].close()
            if not g.get("closed"):
                for reader in g["readers"]:
                    reader.close()
            if g["program"]:
                g["program"].close()
        for handle in self.held:
            win.k32.CloseHandle(handle)
        self.held = []


def serve(session, stdin):
    owner = Owner(session, stdin)
    print(json.dumps({"arguments": owner.arguments()}), flush=True)
    sys.stdin.read()
    owner.close()


if __name__ == "__main__":
    {"serve": serve}[sys.argv[1]](*sys.argv[2:])
