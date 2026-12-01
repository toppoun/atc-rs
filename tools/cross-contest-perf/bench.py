"""Cross-Contest Watch benchmarks on Windows through ConPTY. Standard library only.

Subcommands (run from the repository root with `python -I`):

  copy     Copy a Workspace without `.git` into a new directory (read-only on the source).
  open     Home -> Open -> manual switch -> Home -> re-Open, per run in a new process.
  runtime  Open, idle window, then saves to hidden and displayed contests.
  summary  Medians of a results file.

Every run points APPDATA (Global Config, Cookie) and LOCALAPPDATA (Registry) at new
directories under --env, so the user's settings, Registry and credentials are never read
or written. Only the copied Workspace is opened. `runtime` overwrites the copy's sources
with a trivial program, so no user code runs.
"""
import argparse
import csv
import json
import os
from pathlib import Path
import shutil
from statistics import median
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from console import Console, save, stats  # noqa: E402

HOME = "Open/CreateContest"


# --- Workspace and isolation -------------------------------------------------------------

def copy_workspace(source, destination):
    if destination.exists():
        raise SystemExit(f"destination exists: {destination}")
    started = time.perf_counter()
    shutil.copytree(source, destination, ignore=shutil.ignore_patterns(".git"), symlinks=True)
    return time.perf_counter() - started


def contest_dirs(root):
    """Contest ID -> directory, found by `.atc/contest.toml` (no `.git`)."""
    found = {}
    for directory, names, _ in os.walk(root):
        names[:] = [name for name in names if name != ".git"]
        path = Path(directory)
        if (path / ".atc" / "contest.toml").is_file():
            found.setdefault(path.name, path)
            names[:] = []
    return found


def inventory(root):
    contests = contest_dirs(root)
    problems = sources = tests = 0
    for path in contests.values():
        text = (path / ".atc" / "contest.toml").read_text(encoding="utf-8", errors="replace")
        problems += text.count("[[problems]]")
        sources += sum(1 for item in path.iterdir()
                       if item.is_file() and item.suffix in (".py", ".cpp"))
        if (path / "tests").is_dir():
            tests += sum(len(files) for _, _, files in os.walk(path / "tests"))
    return dict(contests=len(contests), problems=problems, sources=sources, test_files=tests)


def isolated(env_root, enabled, tag):
    base = env_root / tag
    if base.exists():
        shutil.rmtree(base)
    roaming = base / "roaming"
    local = base / "local"
    (roaming / "atc").mkdir(parents=True)
    (local / "atc" / "state").mkdir(parents=True)
    runner = sys.executable.replace("\\", "/")
    (roaming / "atc" / "config.toml").write_text(
        f"[watch]\ncross_contest = {str(enabled).lower()}\n"
        f"[runner]\npython = {json.dumps(runner)}\n", encoding="utf-8")
    os.environ["LOCALAPPDATA"] = str(local)
    return roaming


# --- Screen predicates (Phase 8B matrix) ---------------------------------------------------

def wait(console, predicate, timeout=60):
    with console.changed:
        deadline = time.perf_counter() + timeout
        while True:
            screen = console.screen.text()
            if predicate(screen):
                return time.perf_counter()
            remaining = deadline - time.perf_counter()
            if remaining <= 0:
                raise AssertionError(screen)
            console.changed.wait(min(.1, remaining))


def home(console):
    return wait(console, lambda screen: HOME in screen.replace(" ", "") and "DEBUG" not in screen)


def contest(console, cid, enabled):
    debug = "DEBUG next OFF" if enabled else "DEBUG OFF"
    return wait(console, lambda screen: cid in "\n".join(screen.splitlines()[:5])
                and debug.replace(" ", "") in screen.replace(" ", "")
                and "Switch Contest" not in "\n".join(screen.splitlines()[6:30])
                and "Open Contest" not in "\n".join(screen.splitlines()[6:30]))


def open_modal(console, cid, operation, enabled):
    """Enter on the Contest modal -> the contest screen is drawn and accepts input."""
    before = len(console.data)
    console.send(b"c")
    console.wait(operation, before)
    console.send(cid.encode())
    console.wait(f"> {cid}", before)
    start = time.perf_counter()
    console.send(b"\r")
    shown = contest(console, cid, enabled)
    return (shown - start) * 1000


# --- Instrumented build output -------------------------------------------------------------

def traces(prefix, tag):
    """Span counters per confirmation (epoch order), from an instrumented build."""
    rows = []
    for path in sorted(prefix.parent.glob(f"{prefix.name}-{tag}-*.csv"),
                       key=lambda path: int(path.stem.rsplit("-", 1)[1])):
        with path.open(encoding="utf-8") as handle:
            rows.append({row["metric"]: dict(calls=int(row["calls"]),
                                             ms=int(row["inclusive_ns"]) / 1e6)
                         for row in csv.DictReader(handle)})
    return rows


def events(path):
    if not path.is_file():
        return []
    rows = []
    for line in path.read_text(encoding="utf-8").splitlines():
        fields = line.split(",")
        if len(fields) == 3:
            rows.append((fields[1], int(fields[2])))
    return rows


def first_after(path, name, wall, timeout):
    """First `name` event at or after `wall` (ns). Checks at least once."""
    deadline = time.monotonic() + timeout
    while True:
        for event, at in events(path):
            if event == name and at >= wall:
                return at
        if time.monotonic() >= deadline:
            return None
        time.sleep(.01)


def count(path, name):
    return sum(event == name for event, _ in events(path))


# --- Scenarios ------------------------------------------------------------------------------

def run_open(args, enabled, index):
    # Unique per process run, so repeated invocations never overwrite traces or events.
    tag = f"{args.label}-{int(enabled)}-{index}-{time.time_ns()}"
    config = isolated(args.env, enabled, tag)
    prefix = args.trace / "open"
    os.environ["ATC_PHASE8B_TRACE"] = str(prefix)
    os.environ["ATC_PHASE8B_TAG"] = tag
    os.environ.pop("ATC_PHASE8B_RUNTIME", None)
    first, second = args.ids
    started = time.perf_counter()
    console = Console(args.binary, [], args.root, config)
    result = {}
    finished = False
    try:
        result["process_to_home_ms"] = (home(console) - started) * 1000
        result["home"] = stats(console)
        result["first_ms"] = open_modal(console, first, "Open Contest", enabled)
        result["first"] = stats(console)
        result["switch_ms"] = open_modal(console, second, "Switch Contest", enabled)
        result["switch"] = stats(console)
        start = time.perf_counter()
        console.send(b":Back to Workspace Home\r")
        result["return_ms"] = (home(console) - start) * 1000
        result["returned"] = stats(console)
        result["reopen_ms"] = open_modal(console, first, "Open Contest", enabled)
        result["reopened"] = stats(console)
        console.send(b"q")
        finished = True
    finally:
        console.end(finished)
    spans = traces(prefix, tag)
    for name, span in zip(("first_trace", "switch_trace", "reopen_trace"), spans):
        result[name] = span
    return result


def run_runtime(args, enabled, index):
    # Unique per process run, so repeated invocations never overwrite traces or events.
    tag = f"{args.label}-{int(enabled)}-{index}-{time.time_ns()}"
    config = isolated(args.env, enabled, tag)
    os.environ["ATC_PHASE8B_TRACE"] = str(args.trace / "runtime")
    os.environ["ATC_PHASE8B_TAG"] = tag
    log = args.trace / f"events-{tag}.csv"
    log.write_text("", encoding="utf-8")
    os.environ["ATC_PHASE8B_RUNTIME"] = str(log)
    dirs = contest_dirs(args.root)
    shown = args.ids[0]
    plan = [(cid, "first save to a hidden contest") for cid in args.hidden] if enabled else []
    plan += [(args.hidden[0], "second save to the same hidden contest")] if enabled else []
    plan += [(shown, "save in the displayed contest")] * 2
    console = Console(args.binary, [], args.root, config)
    result = dict(saves=[])
    finished = False
    try:
        home(console)
        base = stats(console)
        result["first_ms"] = open_modal(console, shown, "Open Contest", enabled)
        ready = stats(console)
        time.sleep(args.idle)
        idle = stats(console)
        result["idle"] = idle
        result["cpu_open_ms"] = (ready["cpu"] - base["cpu"]) * 1000
        result["cpu_idle_percent"] = 100 * (idle["cpu"] - ready["cpu"]) / (idle["at"] - ready["at"])
        result["layout_passes"] = count(log, "layout-end")
        for number, (cid, kind) in enumerate(plan):
            source = dirs[cid] / "A.py"
            wall = time.time_ns()
            save(source, f"print(input())\n# {tag} {number}\n", atomic=number % 2 == 1)
            row = dict(contest=cid, kind=kind)
            for event in ("accepted", "run-started", "samples-loaded"):
                at = first_after(log, event, wall, 15)
                row[f"{event}_ms"] = None if at is None else (at - wall) / 1e6
            begin = first_after(log, "sample-check-begin", wall, 0)
            end = first_after(log, "sample-check-end", wall, 0)
            if begin is not None and end is not None and (row["accepted_ms"] is None
                                                           or begin - wall <= row["accepted_ms"] * 1e6):
                row["sample_check_ms"] = (end - begin) / 1e6
            result["saves"].append(row)
            time.sleep(args.gap)
        result["after_saves"] = stats(console)
        console.send(b":Back to Workspace Home\r")
        home(console)
        result["returned"] = stats(console)
        console.send(b"q")
        finished = True
    finally:
        console.end(finished)
    return result


def summary(path):
    rows = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line]
    groups = {}
    for row in rows:
        groups.setdefault((row["label"], row["scenario"], row["enabled"]), []).append(row)

    def med(values):
        values = [value for value in values if value is not None]
        return round(median(values), 1) if values else None

    for (label, scenario, enabled), items in groups.items():
        print(f"== {label} {scenario} {'ON' if enabled else 'OFF'} (n={len(items)})")
        if scenario == "open":
            for key in ("first_ms", "switch_ms", "return_ms", "reopen_ms"):
                print(f"  {key}: median {med([item[key] for item in items])} "
                      f"values {[round(item[key], 1) for item in items]}")
            for key in ("regular_open_nofollow", "diagnose_owner", "add_contest",
                        "deferred_sample_check", "sample_utf8_validate",
                        "workspace_start_ui_wait", "workspace_initialize", "baseline_pass",
                        "baseline_fingerprint", "initial_reconcile_sources",
                        "source_read_and_sha256", "notify_registration_batch",
                        "load_display_samples", "inspect_display_target"):
                traced = [item.get("first_trace", {}).get(key) for item in items]
                traced = [value for value in traced if value]
                if traced:
                    print(f"  {key}: calls {med([v['calls'] for v in traced])} "
                          f"ms {med([v['ms'] for v in traced])}")
            print(f"  private MiB (first): {med([i['first']['private'] / 2**20 for i in items])}; "
                  f"handles first/returned: {med([i['first']['handles'] for i in items])}/"
                  f"{med([i['returned']['handles'] for i in items])}")
        else:
            print(f"  first_ms {med([i['first_ms'] for i in items])} cpu_idle% "
                  f"{med([i['cpu_idle_percent'] for i in items])} private MiB "
                  f"{med([i['idle']['private'] / 2**20 for i in items])} threads "
                  f"{med([i['idle']['threads'] for i in items])}")
            kinds = {}
            for item in items:
                for save_row in item["saves"]:
                    kinds.setdefault(save_row["kind"], []).append(save_row)
            for kind, saves in kinds.items():
                print(f"  {kind}: accepted {med([s['accepted_ms'] for s in saves])} "
                      f"run-started {med([s['run-started_ms'] for s in saves])} "
                      f"samples-loaded {med([s['samples-loaded_ms'] for s in saves])} "
                      f"sample-check {med([s.get('sample_check_ms') for s in saves])} (n={len(saves)})")


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    copy = sub.add_parser("copy")
    copy.add_argument("--source", type=Path, required=True)
    copy.add_argument("--dest", type=Path, required=True)
    for name in ("open", "runtime"):
        item = sub.add_parser(name)
        item.add_argument("--binary", type=Path, required=True)
        item.add_argument("--root", type=Path, required=True)
        item.add_argument("--ids", nargs=2, default=["abc083", "abc084"])
        item.add_argument("--runs", type=int, default=3)
        item.add_argument("--modes", default="off,on")
        item.add_argument("--label", required=True)
        item.add_argument("--out", type=Path, required=True)
        item.add_argument("--env", type=Path, default=Path("target/perf-p0p1/env"))
        item.add_argument("--trace", type=Path, default=Path("target/perf-p0p1/trace"))
        item.add_argument("--cache", default="warm", help="label only: warm or fresh")
        if name == "runtime":
            item.add_argument("--hidden", nargs="+", default=["abc466", "abc467", "abc468"])
            item.add_argument("--idle", type=float, default=30)
            item.add_argument("--gap", type=float, default=2)
    summarize = sub.add_parser("summary")
    summarize.add_argument("results", type=Path)
    args = parser.parse_args()
    if args.command == "copy":
        seconds = copy_workspace(args.source.resolve(), args.dest.resolve())
        print(json.dumps(dict(copied=str(args.dest), seconds=round(seconds, 1),
                              **inventory(args.dest))))
        return
    if args.command == "summary":
        summary(args.results)
        return
    args.binary = args.binary.resolve()
    args.root = args.root.resolve()
    args.env = args.env.resolve()
    args.trace = args.trace.resolve()
    args.trace.mkdir(parents=True, exist_ok=True)
    modes = [mode == "on" for mode in args.modes.split(",")]
    scenario = run_open if args.command == "open" else run_runtime
    with args.out.open("a", encoding="utf-8") as output:
        for index in range(args.runs):
            # Alternate the order so neither mode always runs on a warmer cache.
            for enabled in modes[::1 if index % 2 == 0 else -1]:
                row = scenario(args, enabled, index)
                data = dict(label=args.label, scenario=args.command, cache=args.cache,
                            enabled=enabled, index=index, binary=args.binary.name, **row)
                print(json.dumps(data), file=output, flush=True)
                brief = {key: round(value, 1) for key, value in row.items()
                         if key.endswith("_ms") and isinstance(value, float)}
                print(args.label, "ON" if enabled else "OFF", index, brief, flush=True)


if __name__ == "__main__":
    main()
