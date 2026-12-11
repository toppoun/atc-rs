"""DBG0: create the PoC work directory outside the repository and build the programs.

Usage: python -I prepare.py <work_root>

Creates <work_root>/dbg0 poc/ (the name has a space on purpose) with the inputs and the
-g -O0 builds the other scripts use, and <work_root>/dbg0 poc/入力 テスト/ for the
non-ASCII and space path checks. Nothing is written inside the repository.
"""
import os
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from poc_env import GXX  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
CPP = os.path.normpath(os.path.join(HERE, "..", "cpp"))
REPO = os.path.normpath(os.path.join(HERE, "..", "..", "..", "..", ".."))

INPUTS = {
    "in.txt": b"5\n3 1 4 1 5\n",
    # Bytes that exercise text-mode handling on Windows: CRLF, and Ctrl-Z (0x1A).
    "ctrlz.in": b"A\x1aB\r\nC",
}
UNICODE_DIR = "入力 テスト"
UNICODE_INPUT = b"3\r\n10 20 30\r\nextra tokens\r\n"


def build(source, output, cwd):
    subprocess.run([GXX, "-std=c++23", "-g", "-O0", "-Wall", "-Wextra", source, "-o", output], cwd=cwd, check=True)


def main():
    root = os.path.abspath(sys.argv[1])
    if os.path.normcase(root + os.sep).startswith(os.path.normcase(REPO + os.sep)):
        sys.exit("work_root must be outside the repository")
    poc = os.path.join(root, "dbg0 poc")
    sub = os.path.join(poc, UNICODE_DIR)
    os.makedirs(sub, exist_ok=True)
    for name in ("poc.cpp", "bytes.cpp", "fastio.cpp", "spin.cpp", "flood.cpp", "w2_locals.cpp"):
        shutil.copyfile(os.path.join(CPP, name), os.path.join(poc, name))
    shutil.copyfile(os.path.join(CPP, "poc.cpp"), os.path.join(sub, "poc.cpp"))
    for name, data in INPUTS.items():
        with open(os.path.join(poc, name), "wb") as f:
            f.write(data)
    with open(os.path.join(sub, "sample 1.in"), "wb") as f:
        f.write(UNICODE_INPUT)
    for name in ("poc", "bytes", "fastio", "spin", "flood", "w2_locals"):
        build(name + ".cpp", name + ".exe", poc)
    # Program in a non-ASCII directory (debug info names <poc>/poc.cpp). MinGW ld cannot
    # open a non-ASCII output path when started this way, so build under an ASCII name and move it.
    build("poc.cpp", "poc_2_tmp.exe", poc)
    os.replace(os.path.join(poc, "poc_2_tmp.exe"), os.path.join(sub, "poc 2.exe"))
    # Program whose debug info names the source in the non-ASCII directory. In DBG0 this was
    # built from Git Bash; started from Python the toolchain may fail on the path. Report and go on.
    try:
        build(os.path.join(UNICODE_DIR, "poc.cpp"), "poc_usrc.exe", poc)
    except subprocess.CalledProcessError as error:
        print("poc_usrc.exe was not built (non-ASCII source path): exit %d" % error.returncode, file=sys.stderr)
    print(poc)


if __name__ == "__main__":
    main()
