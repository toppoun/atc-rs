"""DBG0-W2: does the existing `atc test` (current runner) work with non-ASCII paths?

Usage: python -I -B w2_runner_check.py <work_root> <path to atc.exe>
Builds a minimal contest fixture (same shape as tests/verdict_exit_cli.rs) and runs
`atc test A --language cpp` with an isolated config/cache, varying where the contest lives
and where TEMP/TMP point (the runner compiles into a tempfile::tempdir()).
Investigation only; it does not modify atc-rs.
"""
import json
import os
import shutil
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from poc_env import GXX  # noqa: E402

SOURCE = '#include <bits/stdc++.h>\nint main(){long long x; std::cin >> x; std::cout << x << "\\n";}\n'
METADATA = (
    'version = 1\ncontest_id = "abc123"\n'
    '[[problems]]\nindex = "A"\ntitle = "A"\ntask_id = "abc123_a"\n'
    'url = "https://atcoder.jp/contests/abc123/tasks/abc123_a"\nsample_count = 1\n'
)


def toml_string(text):
    return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'


def fixture(parent):
    contest = os.path.join(parent, "abc123")
    shutil.rmtree(parent, ignore_errors=True)
    os.makedirs(os.path.join(contest, ".atc"))
    os.makedirs(os.path.join(contest, "tests", "A"))
    with open(os.path.join(contest, ".atc", "contest.toml"), "w", encoding="utf-8") as f:
        f.write(METADATA)
    for name, text in (("sample-1.in", "42\n"), ("sample-1.out", "42\n")):
        with open(os.path.join(contest, "tests", "A", name), "w", encoding="utf-8") as f:
            f.write(text)
    with open(os.path.join(contest, "A.cpp"), "w", encoding="utf-8") as f:
        f.write(SOURCE)
    return contest


def run(atc, contest, state, temp):
    config = os.path.join(state, "config")
    os.makedirs(os.path.join(config, "atc"), exist_ok=True)
    with open(os.path.join(config, "atc", "config.toml"), "w", encoding="utf-8") as f:
        f.write("runner.cpp_compiler = %s\n" % toml_string(GXX))
    os.makedirs(temp, exist_ok=True)
    env = dict(os.environ)
    env.update({"APPDATA": config, "LOCALAPPDATA": os.path.join(state, "cache"), "NO_COLOR": "1", "TEMP": temp, "TMP": temp})
    out = subprocess.run([atc, "test", "A", "--language", "cpp"], cwd=contest, env=env, capture_output=True, timeout=120)
    text = (out.stdout + out.stderr).decode("utf-8", "replace")
    lines = [l for l in text.splitlines() if l.strip()]
    return {"exit": out.returncode, "tail": lines[-3:]}


def main():
    root = os.path.abspath(sys.argv[1])
    atc = sys.argv[2]
    base = os.path.join(root, "runner")
    ascii_temp = os.path.join(base, "temp ascii")
    jp_temp = os.path.join(base, "一時 フォルダ")
    cases = [
        ("contest ASCII, TEMP ASCII", os.path.join(base, "ascii ws"), ascii_temp),
        ("contest non-ASCII, TEMP ASCII", os.path.join(base, "日本語 ws"), ascii_temp),
        ("contest ASCII, TEMP non-ASCII (e.g. non-ASCII user name)", os.path.join(base, "ascii ws2"), jp_temp),
    ]
    results = []
    for label, parent, temp in cases:
        contest = fixture(parent)
        results.append({"case": label, **run(atc, contest, os.path.join(base, "state"), temp)})
    sys.stdout.reconfigure(encoding="utf-8")
    print(json.dumps(results, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
