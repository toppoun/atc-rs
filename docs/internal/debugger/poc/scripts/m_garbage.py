"""DBG0-M (macOS): expanding a not-yet-constructed container at BP:entry of m_locals.cpp.

Usage: python3 -I -B m_garbage.py <poc_dir> <variable> <seconds> [setting ...]
Stops at BP:entry with the 0x41 stack pattern, requests the children of <variable> without
start/count (as VS Code does for a variable that has no indexedVariables) and waits up to
<seconds>. Each extra argument is an LLDB command run through initCommands, for example
"settings set target.max-children-count 256". Reports the time, the adapter's CPU and RSS, and
whether the adapter still answers a `threads` request.
"""
import json
import os
import subprocess
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_dap import Session  # noqa: E402
from m_locals import markers  # noqa: E402


def adapter_usage(pid):
    out = subprocess.run(["ps", "-o", "%cpu=,rss=", "-p", str(pid)], capture_output=True, text=True).stdout.split()
    return {"cpu": out[0], "rss_mib": round(int(out[1]) / 1024, 1)} if out else None


def main():
    poc, var, seconds = os.path.abspath(sys.argv[1]), sys.argv[2], float(sys.argv[3])
    init = sys.argv[4:]
    m = markers(os.path.join(poc, "m_locals.cpp"))
    s = Session(poc, "garbage-%s-%d" % (var, len(init)))
    cfg = {"program": os.path.join(poc, "m_locals"), "args": ["41"], "cwd": poc, "initCommands": init}
    out = {"variable": var, "initCommands": init}
    try:
        s.launch(cfg, [m["entry"]], os.path.join(poc, "m_locals.cpp"))
        _, st = s.stopped()
        tid = st["body"]["threadId"]
        fr = s.frames(tid, 1)[0]
        sc = s.locals(fr["id"])[0]
        vs = s.vars(sc["variablesReference"])["body"]["variables"]
        v = next(x for x in vs if x["name"] == var)
        out["listed"] = {k: v.get(k) for k in ("value", "indexedVariables", "namedVariables")}
        seq = s.c.send("variables", {"variablesReference": v["variablesReference"]})
        t = time.monotonic()
        samples = []
        while time.monotonic() - t < seconds:
            if seq in s.c.responses:
                break
            time.sleep(2)
            samples.append(adapter_usage(s.c.p.pid))
        resp = s.c.responses.get(seq)
        out["seconds"] = round(time.monotonic() - t, 1)
        out["answered"] = resp is not None
        if resp:
            out["children"] = len((resp.get("body") or {}).get("variables", []))
            out["success"] = resp["success"]
        out["adapter_samples"] = samples[-3:]
        probe = s.c.send("threads")
        time.sleep(2)
        out["threads_answered_within_2s"] = probe in s.c.responses
    finally:
        # The adapter may be busy; close its stdin and kill it if it does not exit.
        s.c.p.kill() if s.c.p.poll() is None and not out.get("answered") else s.close()
        s.c.p.wait()
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
