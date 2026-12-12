"""DBG0-M (macOS): debug build flags and debug information.

Usage: python3 -I -B m_flags.py <poc_dir>
Builds m_poc.cpp with several flag sets (the default atc-rs flags followed by debug flags, -Og,
-O2 -g, without dsymutil's .dSYM, with the .o files removed) and checks, through lldb-dap, whether
the breakpoint at L24 is verified, where it stops, and which locals are readable.
"""
import json
import os
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_dap import BP_LINE, Session  # noqa: E402
from m_env import CXX  # noqa: E402

ATC_DEFAULT = ["-std=c++23", "-O2", "-Wall", "-Wextra"]
CASES = {
    "atc_default_then_g_O0": ATC_DEFAULT + ["-g", "-O0"],
    "atc_default_then_g_Og": ATC_DEFAULT + ["-g", "-Og"],
    "O2_g": ["-std=c++23", "-O2", "-g"],
    "g_O0_fno_omit_fp": ["-std=c++23", "-g", "-O0", "-fno-omit-frame-pointer"],
    "g_O0_dwarf4": ["-std=c++23", "-g", "-O0", "-gdwarf-4"],
}


def check(poc, name, exe, src):
    s = Session(poc, "flags-" + name)
    r = {}
    try:
        resp, bp = s.launch({"program": exe, "cwd": poc, "preRunCommands": ['settings set target.input-path "%s"' % os.path.join(poc, "in.txt")]}, [BP_LINE], src)
        b = bp["body"]["breakpoints"][0]
        r["bp"] = {"verified": b.get("verified"), "line": b.get("line")}
        try:
            _, st = s.stopped(timeout=8)
            fr = s.frames(st["body"]["threadId"], 1)[0]
            r["stop"] = (fr["name"], fr["line"])
            lv = s.vars(s.locals(fr["id"])[0]["variablesReference"])["body"]["variables"]
            r["locals"] = {v["name"]: v["value"] for v in lv}
        except TimeoutError:
            r["stop"] = None
    finally:
        s.close()
    return r


def main():
    poc = os.path.abspath(sys.argv[1])
    src = os.path.join(poc, "m_poc.cpp")
    out = {}
    for name, flags in CASES.items():
        exe = os.path.join(poc, "flags_" + name)
        res = subprocess.run([CXX, *flags, "m_poc.cpp", "-o", exe], cwd=poc, capture_output=True, text=True)
        if res.returncode:
            out[name] = {"build": res.stderr[-300:]}
            continue
        out[name] = {"dSYM": os.path.isdir(exe + ".dSYM"), **check(poc, name, exe, src)}
    # separate compile and link: the executable's debug map names the .o file
    obj = os.path.join(poc, "flags_sep.o")
    exe = os.path.join(poc, "flags_sep")
    subprocess.run([CXX, "-std=c++23", "-g", "-O0", "-c", "m_poc.cpp", "-o", obj], cwd=poc, check=True)
    subprocess.run([CXX, obj, "-o", exe], cwd=poc, check=True)
    out["separate_link_with_o"] = {"dSYM": os.path.isdir(exe + ".dSYM"), **check(poc, "sep", exe, src)}
    os.unlink(obj)
    out["separate_link_o_removed"] = check(poc, "sep-noobj", exe, src)
    # one-step build, then the .dSYM is removed (the temporary .o files are gone too)
    exe = os.path.join(poc, "flags_nodsym")
    subprocess.run([CXX, "-std=c++23", "-g", "-O0", "m_poc.cpp", "-o", exe], cwd=poc, check=True)
    shutil.rmtree(exe + ".dSYM")
    out["one_step_dsym_removed"] = check(poc, "nodsym", exe, src)
    print(json.dumps(out, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
