# Cross-Contest Watch performance harness (Windows)

Developer tool for timing Cross-Contest Watch on a copy of a real Workspace. It drives
the unmodified TUI through a Windows ConPTY and reads process counters. Results and
procedures are recorded in
[docs/internal/windows-cross-contest-performance-p0-p1.md](../../docs/internal/windows-cross-contest-performance-p0-p1.md),
[docs/internal/windows-cross-contest-performance-p2.md](../../docs/internal/windows-cross-contest-performance-p2.md),
[docs/internal/windows-cross-contest-performance-p3.md](../../docs/internal/windows-cross-contest-performance-p3.md),
[docs/internal/windows-cross-contest-performance-p4a.md](../../docs/internal/windows-cross-contest-performance-p4a.md),
[docs/internal/windows-cross-contest-performance-p4b.md](../../docs/internal/windows-cross-contest-performance-p4b.md),
[docs/internal/windows-cross-contest-performance-p4c.md](../../docs/internal/windows-cross-contest-performance-p4c.md),
and [docs/internal/contest-view-performance-p4d.md](../../docs/internal/contest-view-performance-p4d.md).
Requires Windows 10 1809 or later and Python 3 (standard library only).

| File | Role |
| --- | --- |
| `bench.py` | `copy`, `open`, `runtime`, `cycles`, `init`, `verify`, `prepare` and `summary` subcommands |
| `console.py` | ConPTY console, screen model, process counters (handles, CPU, memory, threads) |
| `instrument.py` | Writes an instrumented copy of a source tree for phase timings and file-open counts |
| `probe.rs` | Measurement module injected by `instrument.py`; never part of the product |

## Safety

- Every run sets `APPDATA` and `LOCALAPPDATA` to new directories under
  `target/perf-p0p1/env`, so the user's Global Config, Cookie and Registry are not used.
  Config contains only `watch.cross_contest` and `runner.python`.
- `copy` reads the source Workspace and skips `.git`. Measure only the copies.
  `runtime` overwrites `A.py` in a few contests of the copy with `print(input())`.
- Keep Workspaces, traces and results under `target/` (not tracked). Do not commit
  them or quote source or sample contents in reports.

## Usage

From the repository root in Git Bash or PowerShell:

```sh
# Builds: release under test, plus instrumented copies of the before/after trees.
cargo build --locked --release
git archive <base> | tar -x -C target/perf-p0p1/src-before
python -I tools/cross-contest-perf/instrument.py --source . --out target/perf-p0p1/after-probe --name p1_after_probe
cargo build --locked --release --manifest-path target/perf-p0p1/after-probe/Cargo.toml --target-dir target

# Workspace copies. A new copy is the "first access" state (files never opened before).
python -I tools/cross-contest-perf/bench.py copy --source <workspace> --dest target/perf-p0p1/ws/template
python -I tools/cross-contest-perf/bench.py copy --source target/perf-p0p1/ws/template --dest target/perf-p0p1/ws/warm

# Measurements append JSON lines.
python -I tools/cross-contest-perf/bench.py open --binary target/release/atc.exe --root target/perf-p0p1/ws/warm --runs 5 --label after --out target/perf-p0p1/results.jsonl
python -I tools/cross-contest-perf/bench.py runtime --binary target/release/p1_after_probe.exe --root target/perf-p0p1/ws/warm --runs 3 --modes on --label after-runtime --out target/perf-p0p1/results.jsonl
python -I tools/cross-contest-perf/bench.py cycles --binary target/release/atc.exe --root target/perf-p0p1/ws/warm --runs 3 --modes on --cycles 5 --idle 10 --label after-cycles --out target/perf-p0p1/results.jsonl
python -I tools/cross-contest-perf/bench.py summary target/perf-p0p1/results.jsonl
```

`open` measures Enter on the Contest modal to the drawn contest screen for the first
Open, a manual switch, Workspace Home return and re-Open, alternating OFF/ON per run.
With an instrumented binary it also stores span counters per confirmation
(`first_trace`, ...), for example `regular_open_nofollow` (no-follow opens of regular
files), `diagnose_owner`, `deferred_sample_check` and `sample_utf8_validate`. P4C and later
also report `view_sample_check` (the one sample read of a view preparation step),
`inspect_view_target` and `attach_validation`. `attach_reuse_check` is specific to the P4C
attachment path. `load_display_stress` counts one call per problem before P4D and one call
per preparation step from P4D; compare its total time. The R1 attachment checks an unverified generation on the watch thread.
With `--template <workspace>`, each run copies the template under `--root` first, so the
samples are read for the first time.

`init` opens `--ids[0]` and waits until the status line no longer shows
`Initializing watches` (every contest watched, P4A and later). `--during` adds one action
right after the draw: `save` (saves `A.py` of `--hidden[-1]`, reports save -> admission with
an instrumented binary), `switch` (manual switch to `--ids[1]`) or `home` (Workspace Home,
then Open `--ids[1]`). An instrumented binary also reports the background slices
(`init_slices`, `init_slice_max_ms`) and the `init-complete` event.

`verify` (instrumented builds only) opens `--ids[0]`, waits until every contest is watched,
then saves `--file` (default `A.py`) in the hidden `--large` contest. At that save's
contest-level sample check (`sample-check-begin`) it runs `--during`: `save` (saves `A.py` of
`--ids[0]`), `switch` (Enter on a Switch Contest modal for `--ids[1]` prepared before the save)
or `home` (Workspace Home, then Open `--ids[0]`). It reports the check time (`check_ms`), the
watch thread's turns of 5 ms or more during the check (`max_turn_ms`), the action's response,
and save -> reserved (`save-reserved`, P4B and later) -> accepted -> Sample Test start. With
`--template <workspace>`, each run copies the template under `--root` first, so the samples
are read for the first time.

`prepare` (instrumented builds for the watch thread and admission figures) opens `--ids[0]`,
waits until every contest is watched, then prepares the view of the large contest `--large`:
Enter on a Switch Contest modal for it (`--during save` also saves `A.py` of `--ids[1]`
right after Enter), or with `--auto` a save of `--file` in the hidden `--large` contest and
the automatic switch to it. It reports the time to the drawn large contest (`shown_ms`), the
watch thread's turns of 5 ms or more until then (`max_turn_ms`), the other save's save ->
accepted (`other_accepted_ms`) or the large save's (`large_accepted_ms`), and the span counters
of the last confirmation (`prepare_trace`). `--template` works as for `verify`.

`runtime` opens `--ids[0]`, waits `--idle` seconds for idle CPU, then saves `A.py` in each
`--hidden` contest, once more in the first one, and twice in the displayed contest. Only an
instrumented binary reports save -> admission (`accepted`), save -> Sample Test start
(`run-started`), samples loaded (`samples-loaded`) and the deferred sample check.

`cycles` opens `--ids[0]`, idles `--idle` seconds in the contest, then repeats `--cycles`
times: Workspace Home, idle in Home, re-Open. It ends with Home and `q`, and records the
time from `q` to process exit (`quit_ms`). Each idle window reports CPU share, private
memory, handles and threads.

`instrument.py` anchors its edits to source text and asserts each match count. When a
function it measures is renamed, update the table in the script instead of loosening it.
