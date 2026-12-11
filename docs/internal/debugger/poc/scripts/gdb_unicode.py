"""DBG0 PoC: isolate non-ASCII path handling in gdb -i=dap on Windows."""
import json
import os
import shutil
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gdb_variants import run_variant  # noqa: E402


def main():
    poc = sys.argv[1]
    sub = os.path.join(poc, "入力 テスト")
    ascii_space = os.path.join(poc, "space dir")
    os.makedirs(ascii_space, exist_ok=True)
    shutil.copyfile(os.path.join(sub, "sample 1.in"), os.path.join(ascii_space, "sample 1.in"))
    res = []
    # U1: non-ASCII program path, no redirection.
    r = run_variant(poc, "u1_program_unicode", [], "", cwd=sub, program=os.path.join(sub, "poc 2.exe"), outs=())
    res.append(r)
    # U2: ASCII program path with a space, absolute non-ASCII input path.
    r = run_variant(poc, "u2_input_unicode_abs", [], '< "%s" > out.txt 2> err.txt' % os.path.join(sub, "sample 1.in"))
    res.append(r)
    # U3: ASCII program, cwd non-ASCII, relative input path with a space.
    r = run_variant(poc, "u3_cwd_unicode_rel", [], '< "sample 1.in" > "out 1.txt" 2> "err 1.txt"', cwd=sub, program=os.path.join(poc, "poc.exe"), outs=("out 1.txt", "err 1.txt"))
    res.append(r)
    # U4: ASCII-only paths with spaces everywhere (absolute).
    r = run_variant(
        poc,
        "u4_ascii_spaces_abs",
        [],
        '< "%s" > "%s" 2> "%s"' % (os.path.join(ascii_space, "sample 1.in"), os.path.join(ascii_space, "out 1.txt"), os.path.join(ascii_space, "err 1.txt")),
        cwd=ascii_space,
        program=os.path.join(poc, "poc.exe"),
        outs=("out 1.txt", "err 1.txt"),
    )
    res.append(r)
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(res, ensure_ascii=True, indent=1))


if __name__ == "__main__":
    main()
