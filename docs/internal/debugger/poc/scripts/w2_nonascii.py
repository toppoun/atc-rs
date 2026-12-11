"""DBG0-W2: which compile paths fail with non-ASCII directories, and through which launcher.

Usage: python -I -B w2_nonascii.py <work_root> <w2_spawn.exe>
Launchers: Python subprocess (CreateProcessW), Rust std::process::Command (w2_spawn.exe),
and Git Bash (as DBG0 used), when available.
"""
import json
import os
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from poc_env import GXX  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.normpath(os.path.join(HERE, "..", "cpp", "poc.cpp"))
BASH = os.environ.get("ATC_DBG0_BASH", r"C:\Program Files\Git\bin\bash.exe")
FLAGS = ["-std=c++23", "-g", "-O0"]


def python_run(cwd, args):
    out = subprocess.run([GXX, *args], cwd=cwd, capture_output=True)
    err = out.stderr.decode("utf-8", "replace")
    first = next((l for l in err.splitlines() if "error" in l or "cannot" in l), "")
    return out.returncode, first.strip()


def rust_run(spawn, cwd, source, output):
    out = subprocess.run([spawn, GXX, cwd, source, output], capture_output=True)
    return out.stdout.decode("utf-8", "replace").strip()


def bash_run(cwd, source, output):
    if not os.path.exists(BASH):
        return "bash not found"
    to_posix = lambda p: p.replace("\\", "/")
    script = 'cd "%s" && "%s" %s "%s" -o "%s"' % (to_posix(cwd), to_posix(GXX), " ".join(FLAGS), to_posix(source), to_posix(output))
    out = subprocess.run([BASH, "-c", script], capture_output=True)
    return "exit=%d" % out.returncode


def main():
    root = os.path.abspath(sys.argv[1])
    spawn = sys.argv[2]
    base = os.path.join(root, "nonascii")
    ascii_dir = os.path.join(base, "ascii dir")
    jp_dir = os.path.join(base, "日本語 dir")
    for d in (ascii_dir, jp_dir):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
        shutil.copyfile(SOURCE, os.path.join(d, "poc.cpp"))
    a, j = ascii_dir, jp_dir
    cases = [
        ("ascii all (control)", a, os.path.join(a, "poc.cpp"), os.path.join(a, "out.exe")),
        ("source non-ASCII (abs)", a, os.path.join(j, "poc.cpp"), os.path.join(a, "out_src.exe")),
        ("output non-ASCII (abs)", a, os.path.join(a, "poc.cpp"), os.path.join(j, "out_dst.exe")),
        ("output non-ASCII (abs, forward slashes)", a, os.path.join(a, "poc.cpp").replace("\\", "/"), os.path.join(j, "out_fs.exe").replace("\\", "/")),
        ("cwd non-ASCII, abs ASCII paths", j, os.path.join(a, "poc.cpp"), os.path.join(a, "out_cwd.exe")),
        ("cwd non-ASCII, relative paths", j, "poc.cpp", "out_rel.exe"),
        ("runner shape: source+cwd non-ASCII, output ASCII", j, os.path.join(j, "poc.cpp"), os.path.join(a, "out_runner.exe")),
    ]
    results = []
    for label, cwd, src, dst in cases:
        produced_path = dst if os.path.isabs(dst) else os.path.join(cwd, dst)
        row = {"case": label}
        for name in ("python", "rust", "bash"):
            if os.path.exists(produced_path):
                os.remove(produced_path)
            if name == "python":
                code, first = python_run(cwd, [*FLAGS, src, "-o", dst])
                row[name] = "exit=%d produced=%s %s" % (code, os.path.exists(produced_path), first)
            elif name == "rust":
                row[name] = rust_run(spawn, cwd, src, dst)
            else:
                row[name] = bash_run(cwd, src, dst) + " produced=%s" % os.path.exists(produced_path)
        results.append(row)
    # Split compile and link for the failing output case.
    obj = os.path.join(j, "poc.o")
    code_c, first_c = python_run(a, [*FLAGS, "-c", os.path.join(a, "poc.cpp"), "-o", obj])
    results.append({"case": "compile only (-c), object in non-ASCII dir", "python": "exit=%d produced=%s %s" % (code_c, os.path.exists(obj), first_c)})
    obj_a = os.path.join(a, "poc.o")
    python_run(a, [*FLAGS, "-c", os.path.join(a, "poc.cpp"), "-o", obj_a])
    exe = os.path.join(j, "linked.exe")
    code_l, first_l = python_run(a, [obj_a, "-o", exe])
    results.append({"case": "link only, exe in non-ASCII dir", "python": "exit=%d produced=%s %s" % (code_l, os.path.exists(exe), first_l)})
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(results, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
