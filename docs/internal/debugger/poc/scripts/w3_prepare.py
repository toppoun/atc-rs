"""DBG0-W3 (Windows): create the PoC directory outside the repository and build the programs.

Usage: python -I -B w3_prepare.py <work_root>
Creates <work_root>/dbgw3 poc/ (the name has a space on purpose) with the inputs and the MSYS2 g++
builds. The C++ sources are the DBG0, W2 and DBG0-M ones; nothing is written inside the repository.
"""
import os
import shutil
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from w3_env import CPP, INPUTS, build, outside_repo  # noqa: E402

PROGRAMS = ("m_poc", "m_locals", "m_io", "m_bigout", "m_misc", "spin", "w3_acl", "w3_spawn")
UNICODE_DIR = "入力 テスト"


def main():
    root = outside_repo(sys.argv[1])
    poc = os.path.join(root, "dbgw3 poc")
    sub = os.path.join(poc, UNICODE_DIR)
    os.makedirs(sub, exist_ok=True)
    failures = {}
    for name in PROGRAMS:
        source = os.path.join(CPP, name + ".cpp")
        if not os.path.exists(source):
            continue
        shutil.copyfile(source, os.path.join(poc, name + ".cpp"))
        r = build(name + ".cpp", name + ".exe", poc)
        if r.returncode:
            failures[name] = r.stderr[-500:]
    for name, data in INPUTS.items():
        with open(os.path.join(poc, name), "wb") as f:
            f.write(data)
    if failures:
        print(failures, file=sys.stderr)
    print(poc)


if __name__ == "__main__":
    main()
