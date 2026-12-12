"""DBG0-M (macOS): create the PoC directory outside the repository and build the programs.

Usage: python3 -I -B m_prepare.py <work_root>

Creates <work_root>/dbgm poc/ (the name has a space on purpose) with inputs and `-g -O0` builds made
in place (the debug info then names the sources in this directory), and the subdirectory
"入力 テスト" (Japanese and a space) with its own source, build and input for the path checks.
Set ATC_DBGM_GXX (for example Homebrew g++-16) to also build m_locals with libstdc++.
"""
import os
import shutil
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from m_env import CPP, GXX, build, outside_repo  # noqa: E402

PROGRAMS = ("m_poc", "m_io", "m_bigout", "m_spawn", "m_locals", "m_misc")
INPUTS = {
    "in.txt": b"5\n3 1 4 1 5\n",
    "crlf.in": b"3\r\n10 20 30\r\nextra tokens\r\n",
    "ctrlz.in": b"A\x1aB\r\nC",
    "nul.in": b"1\n\x00\xff\xfe2\n",
    "empty.in": b"",
    "io.in": b"3\n",
}
UNICODE_DIR = "入力 テスト"


def main():
    root = outside_repo(sys.argv[1])
    poc = os.path.join(root, "dbgm poc")
    sub = os.path.join(poc, UNICODE_DIR)
    os.makedirs(sub, exist_ok=True)
    failures = {}
    for name in PROGRAMS:
        shutil.copyfile(os.path.join(CPP, name + ".cpp"), os.path.join(poc, name + ".cpp"))
        res = build(name + ".cpp", name, poc)
        if res.returncode:
            failures[name] = res.stderr[-400:]
    for name, data in INPUTS.items():
        with open(os.path.join(poc, name), "wb") as f:
            f.write(data)
    shutil.copyfile(os.path.join(CPP, "m_poc.cpp"), os.path.join(sub, "m_poc.cpp"))
    with open(os.path.join(sub, "サンプル 1.in"), "wb") as f:
        f.write(INPUTS["in.txt"])
    res = build("m_poc.cpp", "デバッグ 対象", sub)  # non-ASCII source, cwd and output paths
    if res.returncode:
        failures["unicode"] = res.stderr[-400:]
    if GXX:
        res = build("m_locals.cpp", "m_locals_gcc", poc, compiler=GXX)
        if res.returncode:
            failures["m_locals_gcc"] = res.stderr[-400:]
    if failures:
        print(failures, file=sys.stderr)
    print(poc)


if __name__ == "__main__":
    main()
