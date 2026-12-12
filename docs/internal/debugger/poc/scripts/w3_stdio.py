"""DBG0-W3 (Windows): what the program reads and writes through lldb-dap and named pipes.

Usage: python -I -B w3_stdio.py <poc_dir> <22|23> <scenario>[=<method>] [...]
  <method>: script (default, no Python in LLDB), hook, or stdio (the launch option, fixed pipe names)
  bytes        input bytes seen by the program: a normal run with a stdin pipe against the debug run
  cwd          the working directory, and that stdout and stderr are not consoles
  buffering    the pipes' content while the program is stopped (m_io.cpp, two iostream modes)
  bigout       20 MiB on stdout and stderr at the same time, 8 MiB kept
  flood        endless stdout: 2 s, pause, continue, disconnect
  reader_gone  the owner closes the stdout pipe while the program is stopped
  crash        exit code 7, abort(), a null write
  not_started  the owner cancels the pipes before the program connects
"""
import os
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import w3_env as env  # noqa: E402
from w3_dap import Session, console, exe, exit_code, run  # noqa: E402
from w3_restart import launch_config, new_owner, requester_env  # noqa: E402


class Run:
    """One debuggee behind an owner, stopped or running, with any of the launch methods."""

    def __init__(self, poc, version, method, program, args=(), stdin="empty.in", bps=None):
        self.o = new_owner(poc, "stdio", stdin_path=os.path.join(poc, stdin), args=args)
        self.s = Session(poc, version, "stdio-" + program, variables=requester_env(self.o.dir))
        src = os.path.join(poc, program + ".cpp")
        if method == "stdio":
            open(os.path.join(self.o.gen_dir, "1.request"), "x").close()
            while not self.o.generations:
                time.sleep(0.01)
            names = [r.name for r in self.o.generations[1]["readers"]]
            cfg = {"program": exe(poc, program), "args": list(args), "cwd": poc, "stdio": [self.o.input, *names]}
        else:
            cfg = launch_config(poc, self.o.dir, method, program)
        self.launched = self.s.launch(cfg, bps, src)[0]["success"]

    def reader(self, stream=0):
        return self.o.generations[1]["readers"][stream]

    def end(self):
        self.s.close()
        report = self.o.close()
        shutil.rmtree(self.o.dir, ignore_errors=True)
        return report.get(1)


def bytes_(poc, version, method="script"):
    out = {}
    for name in ("in.txt", "crlf.in", "ctrlz.in", "nul.in", "empty.in"):
        with open(os.path.join(poc, name), "rb") as f:
            data = f.read()
        normal = subprocess.run([exe(poc, "m_misc"), "bytes"], input=data, capture_output=True, cwd=poc, env=env.child_env()).stdout
        r = Run(poc, version, method, "m_misc", ["bytes"], name)
        code = exit_code(r.s)
        time.sleep(0.2)
        debug = bytes(r.reader().retained)
        r.end()
        out[name] = {"file_bytes": len(data), "normal": normal.decode().strip(), "same": normal == debug, "exit": code}
    return out


def cwd(poc, version, method="script"):
    r = Run(poc, version, method, "m_misc", ["cwd"], "in.txt")
    code = exit_code(r.s)
    time.sleep(0.2)
    return {"expected": poc, "program_said": r.o.text(1), "exit": code, "session_dir_is_different": r.o.dir != poc, "end": bool(r.end())}


def buffering(poc, version, method="script"):
    out = {}
    for mode in ("sync", "fast"):
        r = Run(poc, version, method, "m_io", [mode], "io.in", [22])
        row, after = {}, 0
        for k in (1, 2):
            after, st = r.s.stopped(after=after)
            after += 1
            time.sleep(0.3)
            row["stop %d" % k] = [r.o.text(1, 0), r.o.text(1, 1)]
            if k == 2:
                r.s.c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "m_io.cpp")}, "breakpoints": []})
            r.s.c.request("continue", {"threadId": st["body"]["threadId"]})
        row["exit"] = exit_code(r.s)
        time.sleep(0.2)
        row["end"] = [r.o.text(1, 0), r.o.text(1, 1)]
        r.end()
        out[mode] = row
    return out


def bigout(poc, version, method="script"):
    t = time.monotonic()
    r = Run(poc, version, method, "m_bigout", ["20"])
    code = exit_code(r.s, 60)
    seconds = round(time.monotonic() - t, 2)
    for k in (0, 1):
        r.reader(k).done.wait(10)
    return {"exit": code, "seconds": seconds, "streams": [{k: x[k] for k in ("total", "kept", "dropped")} for x in r.end()]}


def flood(poc, version, method="script"):
    r = Run(poc, version, method, "m_misc", ["flood"])
    s, out = r.s, {}
    time.sleep(2)
    out["MiB after 2 s"] = r.reader().total >> 20
    tid = s.c.request("threads")["body"]["threads"][0]["id"]
    n = s.go("pause", tid)
    _, st = s.stopped(after=n)
    out["pause"] = [st["body"]["reason"], st["body"].get("description")]
    time.sleep(0.3)
    a = r.reader().total
    time.sleep(1)
    out["growth while paused"] = r.reader().total - a
    s.go("continue", st["body"]["threadId"])
    time.sleep(1)
    out["MiB in 1 s after continue"] = (r.reader().total - a) >> 20
    kids = env.descendants(s.c.p.pid)
    t = time.monotonic()
    out["disconnect"] = s.c.request("disconnect", {"terminateDebuggee": True})["success"]
    while any(k.alive() for k in kids) and time.monotonic() - t < 5:
        time.sleep(0.01)
    out["gone_ms"], out["left"] = round((time.monotonic() - t) * 1000), [k.name for k in kids if k.alive()]
    out["kept"] = r.end()[0]["kept"]
    return out


def reader_gone(poc, version, method="script"):
    r = Run(poc, version, method, "m_poc", (), "in.txt", [24])
    _, st = r.s.stopped()
    r.reader().close()
    r.s.c.request("setBreakpoints", {"source": {"path": os.path.join(poc, "m_poc.cpp")}, "breakpoints": []})
    n = r.s.go("continue", st["body"]["threadId"])
    code = exit_code(r.s, 10, n)
    time.sleep(0.2)
    err = r.o.text(1, 1)
    r.o.generations[1]["readers"].pop(0)
    return {"exit": code, "stderr_lines": err.count("\n"), "end": bool(r.end())}


def crash(poc, version, method="script"):
    out = {}
    for mode in ("exit7", "abort", "segv"):
        r = Run(poc, version, method, "m_misc", [mode])
        row = {}
        try:
            _, st = r.s.stopped(timeout=5)
            f = r.s.frames(st["body"]["threadId"], 8)
            row["stopped"] = [st["body"]["reason"], (st["body"].get("description") or "")[:90], [(x["name"][:40], x.get("line")) for x in f]]
            n = r.s.go("continue", st["body"]["threadId"])
            row["after_continue"] = exit_code(r.s, 3, n)
        except TimeoutError:
            row["stopped"] = None
            row["exit"] = exit_code(r.s, 2)
        row["console"] = console(r.s.c, 120).get("console")
        row["end"] = [x["events"] for x in r.end()]
        out[mode] = row
    return out


def not_started(poc, version, method="script"):
    """The session is cancelled after arming and before the launch: the waits end and nothing can connect."""
    o = new_owner(poc, "cancel")
    open(os.path.join(o.gen_dir, "1.request"), "x").close()
    while not os.path.exists(os.path.join(o.gen_dir, "1.ready")):
        time.sleep(0.01)
    names = [r.name for r in o.generations[1]["readers"]]
    t = time.monotonic()
    report = o.close()[1]
    ms = round((time.monotonic() - t) * 1000)
    s = Session(poc, version, "stdio-cancelled")
    s.launch({"program": exe(poc), "cwd": poc, "stdio": [os.path.join(poc, "in.txt"), *names]})
    code = exit_code(s, 10)
    s.close()
    return {"closed_ms": ms, "events": [x["events"] for x in report], "later_launch_exit": code, "received": [x["total"] for x in report]}


SCENARIOS = {"bytes": bytes_, "cwd": cwd, "buffering": buffering, "bigout": bigout, "flood": flood, "reader_gone": reader_gone, "crash": crash, "not_started": not_started}

if __name__ == "__main__":
    run(SCENARIOS, sys.argv[1:])
