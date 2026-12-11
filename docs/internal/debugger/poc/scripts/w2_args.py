"""DBG0-W2: GDB DAP string `args` redirection with special characters in paths (Windows).

Usage: python -I -B w2_args.py <poc_dir>
Each case puts the input and output files in a directory whose name contains special
characters, passes `< "<input>" > "<output>"` as the launch `args` string, and checks that
the program read the input and wrote the output.
"""
import json
import os
import shutil
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dap_client import DapClient  # noqa: E402
from poc_env import GDB  # noqa: E402

NAMES = ["sp ace", "amp&er", "car^et", "per%cent%", "quo'te", "pa(ren)", "semi;colon", "com,ma",
         "eq=ual", "bang!", "hash#", "dol$lar", "at@", "br[ack]et", "br{ace}", "til~de",
         "back`tick", "plus+", "日本語"]
EXPECTED = b"sum 14 extra 0"


def run(poc, args, cwd, out_path):
    if os.path.exists(out_path):
        os.remove(out_path)
    c = DapClient([GDB, "-q", "-i=dap"], cwd=poc)
    c.request("initialize", {"clientID": "poc", "adapterID": "gdb", "linesStartAt1": True, "pathFormat": "path"})
    seq = c.send("launch", {"program": os.path.join(poc, "poc.exe"), "args": args, "cwd": cwd})
    c.wait_event("initialized")
    c.request("configurationDone")
    c.wait_response(seq, 30)
    try:
        _, ev = c.wait_event("exited", 15)
        code = ev["body"].get("exitCode")
    except TimeoutError:
        code = "TIMEOUT"
    noise = [o.get("output", "").strip() for o in c.outputs() if "no input" in o.get("output", "") or "rror" in o.get("output", "")]
    try:
        c.request("disconnect", {"terminateDebuggee": True}, timeout=10)
    except TimeoutError:
        pass
    c.close()
    data = open(out_path, "rb").read() if os.path.exists(out_path) else None
    ok = data is not None and EXPECTED in data
    return {"exit": code, "ok": ok, "dap_output": noise[:2]}


def main():
    poc = sys.argv[1]
    root = os.path.join(poc, "special")
    shutil.rmtree(root, ignore_errors=True)
    results = []
    for name in NAMES:
        d = os.path.join(root, name)
        os.makedirs(d)
        shutil.copyfile(os.path.join(poc, "in.txt"), os.path.join(d, "in.txt"))
        inp, out = os.path.join(d, "in.txt"), os.path.join(d, "out.txt")
        results.append({"dir": name, "quoted": run(poc, '< "%s" > "%s"' % (inp, out), poc, out)})
    d = os.path.join(root, "sp ace")
    inp, out = os.path.join(d, "in.txt"), os.path.join(d, "out.txt")
    results.append({"dir": "sp ace", "unquoted": run(poc, "< %s > %s" % (inp, out), poc, out)})
    results.append({"dir": "(no space)", "relative quoted": run(poc, '< "in.txt" > "rel-out.txt"', poc, os.path.join(poc, "rel-out.txt"))})
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(results, ensure_ascii=False))


if __name__ == "__main__":
    main()
