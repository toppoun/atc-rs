"""DBG0 PoC: redirect the debuggee's stdout/stderr to Windows named pipes owned by the caller.

Checks live output while stopped, stdout/stderr separation, and what happens when the reader
stops reading (backpressure) and is then closed.
"""
import _winapi
import json
import os
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402

from poc_env import GDB  # noqa: E402


class PipeServer:
    def __init__(self, name, limit=None):
        self.name = name
        self.limit = limit
        self.data = bytearray()
        self.events = []
        self.handle = _winapi.CreateNamedPipe(
            name,
            _winapi.PIPE_ACCESS_INBOUND,
            0,  # PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT
            1,
            4096,
            4096,
            0,
            _winapi.NULL,
        )
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self):
        try:
            _winapi.ConnectNamedPipe(self.handle, False)
            self.events.append(("connected", time.monotonic()))
            while True:
                if self.limit is not None and len(self.data) >= self.limit:
                    self.events.append(("limit reached; stop reading", len(self.data)))
                    return
                chunk, _ = _winapi.ReadFile(self.handle, 4096)
                if not chunk:
                    break
                self.data += chunk
        except OSError as e:
            self.events.append(("end", e.winerror if hasattr(e, "winerror") else str(e)))

    def close(self):
        _winapi.CloseHandle(self.handle)


def run(poc, label, program, source, bp_line, out_limit=None, wait_exit=10):
    tag = "%d" % os.getpid()
    out = PipeServer(r"\\.\pipe\atc-dbg0-%s-%s-out" % (tag, label), out_limit)
    err = PipeServer(r"\\.\pipe\atc-dbg0-%s-%s-err" % (tag, label))
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-pipe-%s.log" % label))
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    args = '< in.txt > %s 2> %s' % (out.name, err.name)
    seq = c.send("launch", {"program": program, "args": args, "cwd": poc})
    c.wait_event("initialized")
    if bp_line:
        c.request("setBreakpoints", {"source": {"path": source}, "breakpoints": [{"line": bp_line}]})
    c.request("configurationDone")
    c.wait_response(seq, 30)
    res = {"label": label, "args": args}
    if bp_line:
        _, ev = c.wait_event("stopped", 20)
        tid = ev["body"]["threadId"]
        res["at_stop1"] = (bytes(out.data).decode(), bytes(err.data).decode())
        before = len(c.events)
        c.request("continue", {"threadId": tid})
        c.wait_event("stopped", 20, after=before)
        time.sleep(0.3)
        res["at_stop2"] = (bytes(out.data).decode(), bytes(err.data).decode())
        c.request("setBreakpoints", {"source": {"path": source}, "breakpoints": []})
        c.request("continue", {"threadId": tid})
    try:
        _, ex = c.wait_event("exited", wait_exit)
        res["exited"] = ex["body"]
    except TimeoutError:
        res["exited"] = "not exited (blocked?)"
        res["blocked_out_bytes"] = len(out.data)
        tid = c.request("threads")["body"]["threads"][0]["id"]
        before = len(c.events)
        c.request("pause", {"threadId": tid})
        try:
            c.wait_event("stopped", 10, after=before)
            st = c.request("stackTrace", {"threadId": 1, "levels": 6})
            res["blocked_frames"] = [f["name"] for f in st.get("body", {}).get("stackFrames", [])][:6]
        except TimeoutError:
            res["blocked_frames"] = "pause timeout"
        r = c.request("terminate", None, timeout=10)
        res["terminate"] = r["success"]
        try:
            c.wait_event("exited", 10)
            res["exited_after_terminate"] = True
        except TimeoutError:
            res["exited_after_terminate"] = False
    time.sleep(0.3)
    res["final_out"] = bytes(out.data[:200]).decode(errors="replace")
    res["final_out_len"] = len(out.data)
    res["final_err"] = bytes(err.data).decode()
    res["pipe_events"] = {"out": out.events, "err": err.events}
    c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    res["gdb_exit"] = c.close()
    out.close()
    err.close()
    time.sleep(0.3)
    res["leftover"] = processes(os.path.basename(program))
    return res


def main():
    poc = sys.argv[1]
    results = [run(poc, "live", os.path.join(poc, "poc.exe"), os.path.join(poc, "poc.cpp"), 20)]
    results.append(run(poc, "flood", os.path.join(poc, "flood.exe"), None, None, out_limit=64 * 1024, wait_exit=5))
    print(json.dumps(results, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
