"""Cross-Contest Watch benchmarks on Windows through ConPTY. Standard library only.

Subcommands (run from the repository root with `python -I`):

  copy     Copy a Workspace without `.git` into a new directory (read-only on the source).
  open     Home -> Open -> manual switch -> Home -> re-Open, per run in a new process.
  runtime  Open, idle window, then saves to hidden and displayed contests.
  cycles   Open, idle in the contest, then repeated Home (idle) -> re-Open, then quit from
           Home. Idle CPU, memory, handles and threads per state and per cycle.
  verify   P4B: an action (save, manual switch, Home -> re-Open) while the first save to a
           hidden large contest is in its contest-level sample check.
  prepare  P4C: the display preparation of a large contest, by a manual switch (optionally
           with a save to another contest right after Enter) or by the automatic switch
           after a save to it.
  init     P4A background initialization: Open -> drawn, then until the status line no longer
           shows "Initializing watches", with one action right after the draw (--during): a
           save to a contest that is not indexed yet, a manual switch, or Home -> re-Open.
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
    root = args.root
    if args.template is not None:
        # P4C: files never opened before. The copy is made before the process starts.
        root = args.root / tag
        copy_workspace(args.template.resolve(), root)
    config = isolated(args.env, enabled, tag)
    prefix = args.trace / "open"
    os.environ["ATC_PHASE8B_TRACE"] = str(prefix)
    os.environ["ATC_PHASE8B_TAG"] = tag
    os.environ.pop("ATC_PHASE8B_RUNTIME", None)
    first, second = args.ids
    started = time.perf_counter()
    console = Console(args.binary, [], root, config)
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
        if args.template is not None:
            shutil.rmtree(root, ignore_errors=True)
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


def idle(console, seconds):
    """Process counters after `seconds` without input, with the CPU share of that window."""
    begin = stats(console)
    time.sleep(seconds)
    end = stats(console)
    end["cpu_percent"] = 100 * (end["cpu"] - begin["cpu"]) / (end["at"] - begin["at"])
    return end


def run_cycles(args, enabled, index):
    tag = f"{args.label}-{int(enabled)}-{index}-{time.time_ns()}"
    config = isolated(args.env, enabled, tag)
    os.environ["ATC_PHASE8B_TRACE"] = str(args.trace / "cycles")
    os.environ["ATC_PHASE8B_TAG"] = tag
    os.environ.pop("ATC_PHASE8B_RUNTIME", None)
    first = args.ids[0]
    console = Console(args.binary, [], args.root, config)
    result = dict(cycles=[])
    finished = False
    try:
        home(console)
        result["home_before_open"] = idle(console, args.idle)
        result["first_ms"] = open_modal(console, first, "Open Contest", enabled)
        result["contest_idle"] = idle(console, args.idle)
        for _ in range(args.cycles):
            start = time.perf_counter()
            console.send(b":Back to Workspace Home\r")
            row = dict(return_ms=(home(console) - start) * 1000)
            row["home_idle"] = idle(console, args.idle)
            row["reopen_ms"] = open_modal(console, first, "Open Contest", enabled)
            row["reopened"] = stats(console)
            result["cycles"].append(row)
        console.send(b":Back to Workspace Home\r")
        home(console)
        result["home_final"] = stats(console)
        start = time.perf_counter()
        console.send(b"q")
        console.end(True)
        result["quit_ms"] = (time.perf_counter() - start) * 1000
        finished = True
    finally:
        if not finished:
            console.end(False)
    return result


INIT = "Initializing watches"


def run_init(args, enabled, index):
    tag = f"{args.label}-{int(enabled)}-{index}-{time.time_ns()}"
    config = isolated(args.env, enabled, tag)
    os.environ["ATC_PHASE8B_TRACE"] = str(args.trace / "init")
    os.environ["ATC_PHASE8B_TAG"] = tag
    log = args.trace / f"events-{tag}.csv"
    log.write_text("", encoding="utf-8")
    # Only an instrumented binary writes events: admissions and initialization slices.
    os.environ["ATC_PHASE8B_RUNTIME"] = str(log)
    first, second = args.ids
    dirs = contest_dirs(args.root)
    console = Console(args.binary, [], args.root, config)
    result = dict(during=args.during)
    finished = False
    try:
        home(console)
        result["home"] = stats(console)
        before = len(console.data)
        console.send(b"c")
        console.wait("Open Contest", before)
        console.send(first.encode())
        console.wait(f"> {first}", before)
        start = time.perf_counter()
        wall = time.time_ns()
        console.send(b"\r")
        result["first_ms"] = (contest(console, first, enabled) - start) * 1000
        result["first"] = stats(console)
        result["initializing_at_draw"] = INIT in console.screen.text()
        if args.during == "save":
            # The last contest by ID is indexed last unless its callback promotes it.
            target = args.hidden[-1]
            saved = time.time_ns()
            save(dirs[target] / "A.py", f"print(input())\n# {tag}\n")
            at = first_after(log, "accepted", saved, 15)
            result["save_contest"] = target
            result["save_accepted_ms"] = None if at is None else (at - saved) / 1e6
        elif args.during == "switch":
            result["initializing_at_action"] = INIT in console.screen.text()
            result["action_ms"] = open_modal(console, second, "Switch Contest", enabled)
        elif args.during == "home":
            result["initializing_at_action"] = INIT in console.screen.text()
            begin = time.perf_counter()
            console.send(b":Back to Workspace Home\r")
            result["return_ms"] = (home(console) - begin) * 1000
            result["action_ms"] = open_modal(console, second, "Open Contest", enabled)
        if enabled:
            ready = wait(console, lambda screen: INIT not in screen
                         and "Preparing saved source view" not in screen, timeout=120)
            result["all_ready_ms"] = (ready - start) * 1000
        complete = first_after(log, "init-complete", wall, 0)
        result["init_complete_ms"] = None if complete is None else (complete - wall) / 1e6
        rows = events(log)
        slices, begin = [], None
        for name, at in rows:
            if name == "init-slice-begin":
                begin = at
            elif name == "init-slice-end" and begin is not None:
                slices.append((at - begin) / 1e6)
                begin = None
        if slices:
            result["init_slices"] = len(slices)
            result["init_slice_max_ms"] = max(slices)
            result["init_slice_total_ms"] = sum(slices)
        result["ready"] = stats(console)
        console.send(b":Back to Workspace Home\r")
        home(console)
        begin = time.perf_counter()
        console.send(b"q")
        console.end(True)
        result["quit_ms"] = (time.perf_counter() - begin) * 1000
        finished = True
    finally:
        if not finished:
            console.end(False)
    return result


def run_verify(args, enabled, index):
    """P4B: the first save to a hidden large contest starts its contest-level sample check.
    At the check's begin event, one action (--during): a save in the displayed contest, a
    manual switch (Enter on a prepared modal), or Workspace Home then re-Open. Reports the
    check time, the watch thread's long turns during it, the action's response, and for both
    saves: save -> reserved (P4B) -> accepted -> Sample Test start. Instrumented builds only.
    With --template, each run uses a new copy (files never opened before)."""
    tag = f"{args.label}-{int(enabled)}-{index}-{time.time_ns()}"
    root = args.root
    if args.template is not None:
        root = args.root / tag
        copy_workspace(args.template.resolve(), root)
    config = isolated(args.env, enabled, tag)
    os.environ["ATC_PHASE8B_TRACE"] = str(args.trace / "verify")
    os.environ["ATC_PHASE8B_TAG"] = tag
    log = args.trace / f"events-{tag}.csv"
    log.write_text("", encoding="utf-8")
    os.environ["ATC_PHASE8B_RUNTIME"] = str(log)
    shown, other = args.ids
    dirs = contest_dirs(root)
    console = Console(args.binary, [], root, config)
    result = dict(during=args.during, large=args.large)
    finished = False
    try:
        home(console)
        result["first_ms"] = open_modal(console, shown, "Open Contest", enabled)
        wait(console, lambda screen: INIT not in screen, timeout=120)
        time.sleep(args.idle)
        result["before"] = stats(console)
        if args.during == "switch":
            before = len(console.data)
            console.send(b"c")
            console.wait("Switch Contest", before)
            console.send(other.encode())
            console.wait(f"> {other}", before)
        wall = time.time_ns()
        large = dirs[args.large] / args.file
        save(large, f"int main() {{}}\n// {tag} large\n" if large.suffix == ".cpp"
             else f"print(input())\n# {tag} large\n")
        begin = first_after(log, "sample-check-begin", wall, 15)
        assert begin is not None, "the large contest's sample check did not start"
        acted = time.time_ns()
        if args.during == "save":
            save(dirs[shown] / "A.py", f"print(input())\n# {tag} shown\n")
        elif args.during == "switch":
            start = time.perf_counter()
            console.send(b"\r")
            result["action_ms"] = (contest(console, other, enabled) - start) * 1000
        elif args.during == "home":
            start = time.perf_counter()
            console.send(b":Back to Workspace Home\r")
            result["return_ms"] = (home(console) - start) * 1000
            result["action_ms"] = open_modal(console, shown, "Open Contest", enabled)
        expected = 2 if args.during == "save" else 1
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            rows = events(log)
            if args.during == "home" or sum(name == "accepted" and at >= wall
                                            for name, at in rows) >= expected:
                break
            time.sleep(.01)
        time.sleep(.5)
        rows = [(name, at) for name, at in events(log) if at >= wall]
        accepted = [at for name, at in rows if name == "accepted"]
        reserved = [at for name, at in rows if name == "save-reserved"]
        started = [at for name, at in rows if name == "run-started"]
        ends = [at for name, at in rows if name == "sample-check-end"
                and (not accepted or at <= accepted[0])]
        result["action_after_check_begin_ms"] = (acted - begin) / 1e6
        if ends and args.during != "home":
            result["check_ms"] = (ends[-1] - begin) / 1e6
        window_end = accepted[0] if accepted else (ends[-1] if ends else None)
        turns = [int(name.split("-")[2]) / 1000 for name, at in rows
                 if name.startswith("turn-us-") and window_end is not None
                 and begin <= at <= window_end + 50_000_000]
        result["long_turns"] = len(turns)
        result["max_turn_ms"] = max(turns) if turns else 0.0
        if accepted:
            result["large_accepted_ms"] = (accepted[0] - wall) / 1e6
        if reserved:
            result["large_reserved_ms"] = (reserved[0] - wall) / 1e6
            if accepted:
                result["large_reserved_to_accepted_ms"] = (accepted[0] - reserved[0]) / 1e6
        if accepted and started:
            after = [at for at in started if at >= accepted[0]]
            if after:
                result["large_accepted_to_run_ms"] = (after[0] - accepted[0]) / 1e6
        if args.during == "save":
            # P4A processes the displayed save after the check, admitting it at once; P4B
            # reserves it at once and admits it after the earlier save.
            processed = reserved[1] if len(reserved) > 1 else (
                accepted[1] if len(accepted) > 1 else None)
            result["shown_processed_ms"] = None if processed is None else (processed - acted) / 1e6
            result["shown_accepted_ms"] = (accepted[1] - acted) / 1e6 if len(accepted) > 1 else None
        result["after"] = stats(console)
        if args.during != "home":
            console.send(b":Back to Workspace Home\r")
            home(console)
        begin_quit = time.perf_counter()
        console.send(b"q")
        console.end(True)
        result["quit_ms"] = (time.perf_counter() - begin_quit) * 1000
        finished = True
    finally:
        if not finished:
            console.end(False)
        if args.template is not None:
            shutil.rmtree(root, ignore_errors=True)
    return result


def run_prepare(args, enabled, index):
    """P4C: the display preparation of the large contest --large. Opens --ids[0], waits until
    every contest is watched, then either Enter on a Switch Contest modal for --large
    (--during none, or save: A.py of --ids[1] is saved right after Enter), or with --auto
    saves --file of the hidden --large contest and waits for the automatic switch to it.
    Reports the time to the drawn large contest (`shown_ms`, from Enter or from the save),
    and with an instrumented build the watch thread's turns of 5 ms or more until then
    (`max_turn_ms`), the other save's save -> accepted (`other_accepted_ms`, including the
    150 ms fixed window) and the large save's save -> accepted (`large_accepted_ms`). With
    --template, each run uses a new copy (files never opened before)."""
    tag = f"{args.label}-{int(enabled)}-{index}-{time.time_ns()}"
    root = args.root
    if args.template is not None:
        root = args.root / tag
        copy_workspace(args.template.resolve(), root)
    config = isolated(args.env, enabled, tag)
    os.environ["ATC_PHASE8B_TRACE"] = str(args.trace / "prepare")
    os.environ["ATC_PHASE8B_TAG"] = tag
    log = args.trace / f"events-{tag}.csv"
    log.write_text("", encoding="utf-8")
    os.environ["ATC_PHASE8B_RUNTIME"] = str(log)
    shown, other = args.ids
    dirs = contest_dirs(root)
    console = Console(args.binary, [], root, config)
    result = dict(during=args.during, large=args.large, auto=args.auto)
    finished = False
    try:
        home(console)
        result["first_ms"] = open_modal(console, shown, "Open Contest", enabled)
        wait(console, lambda screen: INIT not in screen, timeout=120)
        time.sleep(args.idle)
        result["before"] = stats(console)
        if args.auto:
            wall = time.time_ns()
            large = dirs[args.large] / args.file
            start = time.perf_counter()
            save(large, f"int main() {{}}\n// {tag} large\n" if large.suffix == ".cpp"
                 else f"print(input())\n# {tag} large\n")
        else:
            before = len(console.data)
            console.send(b"c")
            console.wait("Switch Contest", before)
            console.send(args.large.encode())
            console.wait(f"> {args.large}", before)
            wall = time.time_ns()
            start = time.perf_counter()
            console.send(b"\r")
            if args.during == "save":
                save(dirs[other] / "A.py", f"print(input())\n# {tag} other\n")
        result["shown_ms"] = (contest(console, args.large, enabled) - start) * 1000
        drawn = time.time_ns()
        expected = 1 if (args.auto or args.during == "save") else 0
        deadline = time.monotonic() + 15
        while expected and time.monotonic() < deadline:
            if sum(name == "accepted" and at >= wall for name, at in events(log)) >= expected:
                break
            time.sleep(.01)
        time.sleep(.5)
        rows = [(name, at) for name, at in events(log) if at >= wall]
        accepted = [at for name, at in rows if name == "accepted"]
        turns = [int(name.split("-")[2]) / 1000 for name, at in rows
                 if name.startswith("turn-us-") and at <= drawn]
        result["long_turns"] = len(turns)
        result["max_turn_ms"] = max(turns) if turns else 0.0
        if accepted:
            key = "large_accepted_ms" if args.auto else "other_accepted_ms"
            result[key] = (accepted[0] - wall) / 1e6
        result["after"] = stats(console)
        console.send(b":Back to Workspace Home\r")
        home(console)
        console.send(b"q")
        finished = True
    finally:
        console.end(finished)
        if args.template is not None:
            shutil.rmtree(root, ignore_errors=True)
    spans = traces(args.trace / "prepare", tag)
    if spans:
        result["prepare_trace"] = spans[-1]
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
        if scenario == "verify":
            for key in ("check_ms", "max_turn_ms", "long_turns", "action_ms", "return_ms",
                        "shown_processed_ms", "shown_accepted_ms", "large_reserved_ms",
                        "large_reserved_to_accepted_ms", "large_accepted_ms",
                        "large_accepted_to_run_ms", "quit_ms"):
                values = [item.get(key) for item in items]
                if any(value is not None for value in values):
                    print(f"  {key}: median {med(values)} values "
                          f"{[None if v is None else round(v, 1) for v in values]}")
            print(f"  after: private MiB {med([i['after']['private'] / 2**20 for i in items])} "
                  f"handles {med([i['after']['handles'] for i in items])} threads "
                  f"{med([i['after']['threads'] for i in items])}")
            continue
        if scenario == "init":
            for key in ("first_ms", "action_ms", "return_ms", "save_accepted_ms", "all_ready_ms",
                        "init_complete_ms", "init_slices", "init_slice_max_ms",
                        "init_slice_total_ms", "quit_ms"):
                values = [item.get(key) for item in items]
                if any(value is not None for value in values):
                    print(f"  {key}: median {med(values)} values "
                          f"{[None if v is None else round(v, 1) for v in values]}")
            for key in ("initializing_at_draw", "initializing_at_action"):
                if any(key in item for item in items):
                    print(f"  {key}: {[item.get(key) for item in items]}")
            print(f"  ready: private MiB {med([i['ready']['private'] / 2**20 for i in items])} "
                  f"handles {med([i['ready']['handles'] for i in items])} threads "
                  f"{med([i['ready']['threads'] for i in items])}")
            continue
        if scenario == "cycles":
            def counter(key, field):
                return med([item[key][field] for item in items])
            print(f"  first_ms {med([i['first_ms'] for i in items])} quit_ms "
                  f"{med([i['quit_ms'] for i in items])}")
            for key in ("home_before_open", "contest_idle"):
                print(f"  {key}: cpu% {counter(key, 'cpu_percent')} private MiB "
                      f"{round(counter(key, 'private') / 2**20, 1)} handles {counter(key, 'handles')} "
                      f"threads {counter(key, 'threads')}")
            cycles = len(items[0]["cycles"])
            for number in range(cycles):
                rows = [item["cycles"][number] for item in items]
                print(f"  cycle {number + 1}: return {med([r['return_ms'] for r in rows])} ms, "
                      f"reopen {med([r['reopen_ms'] for r in rows])} ms, Home cpu% "
                      f"{med([r['home_idle']['cpu_percent'] for r in rows])} private MiB "
                      f"{round(med([r['home_idle']['private'] for r in rows]) / 2**20, 1)} handles "
                      f"{med([r['home_idle']['handles'] for r in rows])} threads "
                      f"{med([r['home_idle']['threads'] for r in rows])}; reopened handles "
                      f"{med([r['reopened']['handles'] for r in rows])} private MiB "
                      f"{round(med([r['reopened']['private'] for r in rows]) / 2**20, 1)}")
            continue
        if scenario == "open":
            for key in ("first_ms", "switch_ms", "return_ms", "reopen_ms"):
                print(f"  {key}: median {med([item[key] for item in items])} "
                      f"values {[round(item[key], 1) for item in items]}")
            for key in ("regular_open_nofollow", "diagnose_owner", "add_contest",
                        "deferred_sample_check", "sample_utf8_validate",
                        "view_sample_check", "attach_validation",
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
    for name in ("open", "runtime", "cycles", "init", "verify", "prepare"):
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
        if name in ("runtime", "init"):
            item.add_argument("--hidden", nargs="+", default=["abc466", "abc467", "abc468"])
        if name == "init":
            item.add_argument("--during", choices=["none", "save", "switch", "home"],
                              default="none")
        if name == "verify":
            item.add_argument("--during", choices=["none", "save", "switch", "home"],
                              default="none")
            item.add_argument("--large", default="tessoku-book")
            item.add_argument("--file", default="A.py", help="source saved in --large")
            item.add_argument("--idle", type=float, default=1)
            item.add_argument("--template", type=Path,
                              help="copy this Workspace under --root for each run")
        if name == "open":
            item.add_argument("--template", type=Path,
                              help="copy this Workspace under --root for each run")
        if name == "prepare":
            item.add_argument("--during", choices=["none", "save"], default="none")
            item.add_argument("--auto", action="store_true",
                              help="save --file in --large instead of a manual switch")
            item.add_argument("--large", default="tessoku-book")
            item.add_argument("--file", default="A.py", help="source saved in --large")
            item.add_argument("--idle", type=float, default=1)
            item.add_argument("--template", type=Path,
                              help="copy this Workspace under --root for each run")
        if name == "runtime":
            item.add_argument("--idle", type=float, default=30)
            item.add_argument("--gap", type=float, default=2)
        if name == "cycles":
            item.add_argument("--cycles", type=int, default=5)
            item.add_argument("--idle", type=float, default=10)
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
    scenario = dict(open=run_open, runtime=run_runtime, cycles=run_cycles,
                    init=run_init, verify=run_verify, prepare=run_prepare)[args.command]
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
