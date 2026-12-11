"""DBG0 PoC: which way of giving stdin/stdout files to gdb -i=dap works on this host.

Usage: python -I gdb_variants.py <poc_dir>
"""
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient, processes  # noqa: E402

from poc_env import GDB  # noqa: E402


def run_variant(poc, name, gdb_args, launch_args, cwd=None, program=None, outs=("out.txt", "err.txt")):
    cwd = cwd or poc
    for o in outs:
        p = os.path.join(cwd, o)
        if os.path.exists(p):
            os.remove(p)
    c = DapClient([GDB, "-q", *gdb_args, "-i=dap"], cwd=poc, log_path=os.path.join(poc, "dap-var-%s.log" % name))
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    seq = c.send("launch", {"program": program or os.path.join(poc, "poc.exe"), "args": launch_args, "cwd": cwd})
    c.wait_event("initialized")
    c.request("configurationDone")
    launch = c.wait_response(seq, 30)
    result = {"variant": name, "launch_success": launch["success"], "launch_message": launch.get("message")}
    try:
        _, ev = c.wait_event("exited", 15)
        result["exitCode"] = ev["body"].get("exitCode")
    except TimeoutError:
        result["exitCode"] = "TIMEOUT"
    time.sleep(0.2)
    result["dap_output"] = [o.get("output") for o in c.outputs()]
    for o in outs:
        p = os.path.join(cwd, o)
        result[o] = open(p, "rb").read().decode("utf-8", "replace") if os.path.exists(p) else None
    try:
        c.request("disconnect", {"terminateDebuggee": True}, timeout=5)
    except TimeoutError:
        pass
    result["gdb_exit"] = c.close()
    result["leftover"] = processes(os.path.basename(program or "poc.exe"))
    return result


def main():
    poc = sys.argv[1]
    sub = os.path.join(poc, "入力 テスト")
    res = []
    res.append(run_variant(poc, "args_string", [], "< in.txt > out.txt 2> err.txt"))
    res.append(run_variant(poc, "shell_off_seq", ["-iex", "set startup-with-shell off"], ["<", "in.txt", ">", "out.txt", "2>", "err.txt"]))
    res.append(
        run_variant(
            poc,
            "shell_off_unicode",
            ["-iex", "set startup-with-shell off"],
            ["<", os.path.join(sub, "sample 1.in"), ">", os.path.join(sub, "out 1.txt"), "2>", os.path.join(sub, "err 1.txt")],
            cwd=sub,
            program=os.path.join(sub, "poc 2.exe"),
            outs=("out 1.txt", "err 1.txt"),
        )
    )
    res.append(run_variant(poc, "shell_off_stdin_only", ["-iex", "set startup-with-shell off"], ["<", "in.txt"]))
    print(json.dumps(res, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
