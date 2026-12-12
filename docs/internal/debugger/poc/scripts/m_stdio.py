"""DBG0-M (macOS): standard input/output through lldb-dap and FIFOs.

Usage: python3 -I -B m_stdio.py <poc_dir> <scenario> [...]
Scenarios (gen = launch through m_lldb_gen.py and m_owner.py, settings = target.*-path settings):
  bytes      input bytes seen by the program: normal pipe run vs debug run (gen)
  buffering  cout/cerr/printf/endl while stopped, iostreams synced and sync_with_stdio(false) (gen)
  cwd        the debuggee's working directory is the owner's cwd, not the session directory (gen)
  signals    exit code 7, abort(), null write: events and exit codes (gen)
  bigout     20 MiB on stdout and stderr at once (gen)
  flood      endless stdout: 2 s, pause, continue, terminate (gen)
  missing    an output FIFO path, the error path, or the input file does not exist (settings)
  reader_gone the stdout reader closes while the debuggee keeps writing (gen)
"""
import json
import os
import resource
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_dap import Session, gen_cfg, lldb_quote, redirect, summarize_outputs  # noqa: E402
from m_fifo import FifoReader, make_fifo, make_session_dir, maxrss_mib  # noqa: E402
from m_owner import Owner  # noqa: E402

_count = [0]


def run_gen(poc, program, args, stdin, bps=None, src=None, on_stop=None, allow=True, cwd=None, wait_exit=20):
    """Launch `program` through the generation handshake; return (result, owner_result)."""
    _count[0] += 1
    sdir = os.path.join(poc, "sess-stdio-%d-%d" % (os.getpid(), _count[0]))
    owner = Owner(sdir, stdin, cwd=cwd or poc, args=args, allow_restart=allow)
    s = Session(poc, "stdio-%s-%d" % (os.path.basename(program), _count[0]))
    r = {}
    try:
        resp, _ = s.launch(gen_cfg(poc, sdir, program), bps, src)
        r["launch"] = resp.get("success")
        if on_stop:
            r.update(on_stop(s, owner))
        try:
            _, ex = s.c.wait_event("exited", wait_exit)
            r["exitCode"] = ex["body"]["exitCode"]
        except TimeoutError:
            r["exitCode"] = "timeout"
        time.sleep(0.2)
    finally:
        s.close()
        res = owner.close()
        owner.remove()
        r["console_tail"] = (summarize_outputs(s.c).get("console") or "")[-200:]
    return r, res


def bytes_(poc):
    out = {}
    for name in ("in.txt", "crlf.in", "ctrlz.in", "nul.in", "empty.in"):
        path = os.path.join(poc, name)
        with open(path, "rb") as f:
            data = f.read()
        normal = subprocess.run([os.path.join(poc, "m_misc"), "bytes"], input=data, capture_output=True).stdout.decode()
        r, res = run_gen(poc, "m_misc", ["bytes"], path)
        debug = res["generations"][1]["stdout"]["head"]
        out[name] = {"file_bytes": len(data), "normal": normal.strip(), "debug": debug.strip(), "same": normal == debug}
    return out


def buffering(poc):
    src = os.path.join(poc, "m_io.cpp")
    out = {}
    for mode in ("sync", "fast"):
        def on_stop(s, owner):
            snap = {}
            after = 0
            for k in range(2):
                i, st = s.stopped(after=after)
                after = i + 1
                time.sleep(0.3)
                snap["stop%d" % (k + 1)] = {"stdout": owner.snapshot(1, 0), "stderr": owner.snapshot(1, 1)}
                if k == 1:
                    s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
                s.c.request("continue", {"threadId": st["body"]["threadId"]})
            return snap
        r, res = run_gen(poc, "m_io", [mode], os.path.join(poc, "io.in"), [22], src, on_stop)
        r["final_stdout"] = res["generations"][1]["stdout"]["head"]
        r["final_stderr"] = res["generations"][1]["stderr"]["head"]
        out[mode] = r
    return out


def cwd(poc):
    r, res = run_gen(poc, "m_misc", ["cwd"], os.path.join(poc, "in.txt"))
    return {"owner_cwd": poc, "program_said": res["generations"][1]["stdout"]["head"], "exitCode": r["exitCode"]}


def signals(poc):
    out = {}
    for mode in ("exit7", "abort", "segv"):
        def on_stop(s, owner):
            got = {}
            try:
                i, st = s.stopped(timeout=10)
                b = st["body"]
                got["stopped"] = {"reason": b.get("reason"), "description": b.get("description"), "text": b.get("text")}
                fr = s.frames(b["threadId"], 3)
                got["frames"] = [(f["name"], f.get("line")) for f in fr]
                ex = s.c.request("exceptionInfo", {"threadId": b["threadId"]})
                got["exceptionInfo"] = (ex.get("body") or {}).get("description") or ex.get("message")
                s.c.request("continue", {"threadId": b["threadId"]})
            except TimeoutError:
                got["stopped"] = None
            return got
        r, res = run_gen(poc, "m_misc", [mode], os.path.join(poc, "empty.in"), on_stop=on_stop)
        out[mode] = r
    return out


def bigout(poc):
    t = time.monotonic()
    r, res = run_gen(poc, "m_bigout", ["20"], os.path.join(poc, "empty.in"), wait_exit=60)
    g = res["generations"][1]
    return {"seconds": round(time.monotonic() - t, 2), "exitCode": r["exitCode"],
            "stdout": {k: g["stdout"][k] for k in ("total", "kept", "dropped", "truncated")},
            "stderr": {k: g["stderr"][k] for k in ("total", "kept", "dropped", "truncated")},
            "owner_maxrss_mib": maxrss_mib()}


def flood(poc):
    def on_stop(s, owner):
        got = {}
        reader = owner.generations[1]["readers"][0]
        time.sleep(2)
        got["after_2s_total"] = reader.total
        th = s.c.request("threads")["body"]["threads"][0]["id"]
        n = s.n_events()
        s.c.request("pause", {"threadId": th})
        _, st = s.stopped(after=n)
        got["pause_reason"] = st["body"].get("reason")
        time.sleep(0.3)
        a = reader.total
        time.sleep(1.0)
        got["growth_while_paused"] = reader.total - a
        s.c.request("continue", {"threadId": th})
        time.sleep(1.0)
        got["growth_after_continue"] = reader.total - a
        t = time.monotonic()
        # lldb-1703 does not report supportsTerminateRequest and does not answer `terminate`
        # (measured), so stop the way VS Code does without that capability.
        s.c.request("disconnect", {"terminateDebuggee": True})
        _, ex = s.c.wait_event("exited", 10)
        got["terminate_ms"] = round((time.monotonic() - t) * 1000)
        got["terminate_exitCode"] = ex["body"]["exitCode"]
        got["kept"], got["dropped"] = len(reader.buf), reader.dropped
        return got
    r, res = run_gen(poc, "m_misc", ["flood"], os.path.join(poc, "empty.in"), on_stop=on_stop, wait_exit=2)
    r["owner_maxrss_mib"] = maxrss_mib()
    r["self_cpu_seconds"] = round(resource.getrusage(resource.RUSAGE_SELF).ru_utime + resource.getrusage(resource.RUSAGE_SELF).ru_stime, 2)
    return r


def missing(poc):
    out = {}
    base = make_session_dir(os.path.join(poc, "sess-missing-%d" % os.getpid()))
    cases = {
        "stdout_missing": ("out-absent", "err", "in.txt"),
        "stderr_missing": ("out", "err-absent", "in.txt"),
        "stdin_missing": ("out", "err", "absent.in"),
    }
    for name, (o, e, i) in cases.items():
        d = make_session_dir(os.path.join(base, name))
        readers = {}
        for label in (o, e):
            if not label.endswith("absent"):
                readers[label] = FifoReader(make_fifo(d, label), label)
        s = Session(poc, "missing-" + name)
        r = {}
        try:
            cfg = {"program": os.path.join(poc, "m_poc"), "cwd": poc, **redirect("settings", os.path.join(poc, i), os.path.join(d, o), os.path.join(d, e))}
            resp, _ = s.launch(cfg)
            r["launch"] = {"success": resp.get("success"), "message": resp.get("message")}
            try:
                _, ex = s.c.wait_event("exited", 10)
                r["exitCode"] = ex["body"]["exitCode"]
            except TimeoutError:
                r["exitCode"] = "timeout"
        finally:
            s.close()
        for label, rd in readers.items():
            r[label] = rd.finish()["head"]
        for label in (o, e):
            p = os.path.join(d, label)
            if label.endswith("absent"):
                r[label + "_created"] = os.path.exists(p) and {"regular": os.path.isfile(p), "mode": oct(os.stat(p).st_mode & 0o777), "content": open(p, "rb").read()[:80].decode("utf-8", "replace")}
        r["console"] = (summarize_outputs(s.c).get("console") or "")[-300:]
        out[name] = r
    return out


def reader_gone(poc):
    src = os.path.join(poc, "m_poc.cpp")

    def on_stop(s, owner):
        got = {}
        i, st = s.stopped()
        tid = st["body"]["threadId"]
        out_reader = owner.generations[1]["readers"][0]
        got["before_close"] = out_reader.finish()["head"]  # the owner stops reading stdout
        s.c.request("setBreakpoints", {"source": {"path": src}, "breakpoints": []})
        n = s.n_events()
        s.c.request("continue", {"threadId": tid})
        try:
            _, st2 = s.stopped(after=n, timeout=5)
            got["stopped_after_close"] = {"reason": st2["body"].get("reason"), "description": st2["body"].get("description")}
            s.c.request("continue", {"threadId": tid})
        except TimeoutError:
            got["stopped_after_close"] = None
        return got
    # Keep a finished reader from being finished twice by the owner.
    r, res = run_gen(poc, "m_poc", [], os.path.join(poc, "in.txt"), [24], src, on_stop)
    r["stderr_after"] = res["generations"][1]["stderr"]["head"] if res["generations"][1] else None
    return r


SCENARIOS = {"bytes": bytes_, "buffering": buffering, "cwd": cwd, "signals": signals, "bigout": bigout,
             "flood": flood, "missing": missing, "reader_gone": reader_gone}

if __name__ == "__main__":
    poc = os.path.abspath(sys.argv[1])
    for name in sys.argv[2:]:
        print(json.dumps({name: SCENARIOS[name](poc)}, ensure_ascii=False, indent=1, default=str))
