# Debugger checks (macOS and Windows)

Developer tool that runs `atc debugger start` end to end. What it has confirmed is recorded in
[docs/internal/debugger/DBG1_MACOS_RESULTS.md](../../docs/internal/debugger/DBG1_MACOS_RESULTS.md)
(macOS) and [docs/internal/debugger/DBG1_WF_WINDOWS_RESULTS.md](../../docs/internal/debugger/DBG1_WF_WINDOWS_RESULTS.md)
and [DBG3_C_WINDOWS_RESULTS.md](../../docs/internal/debugger/DBG3_C_WINDOWS_RESULTS.md) (Windows).
Python 3 and Node.js 22 or later (standard libraries only) are needed on both systems.

## Personal install (`install.py`)

Installs the debugger of a checkout for everyday use: a release build of atc as `atc-dev` in a
directory of its own (macOS `~/.local/share/atc-dev`, Windows `%LOCALAPPDATA%\atc-dev`) and the
extension, packed as a VSIX, in VS Code's default profile. The stable `atc`, PATH, the shell, and the
VS Code settings stay as they are. Design and conditions: DBG3_DESIGN.md chapters 3, 4, 11, and 12.

```sh
python3 -B tools/debugger-check/install.py               # install, or update to this checkout
python3 -B tools/debugger-check/install.py --status      # what is installed; changes nothing
python3 -B tools/debugger-check/install.py --uninstall   # remove what it installed
```

On Windows run `python -B tools\debugger-check\install.py` (tried there in isolated directories only:
DBG3_C_WINDOWS_RESULTS.md 4). Once, set `"atc.executablePath"` in the VS Code user settings to the path that
it prints. After each install, reload every VS Code window (Developer: Reload Window).

Quit `atc-dev` and VS Code before an update or a removal, and start no debugging until it has
ended. It refuses, and changes nothing, while the state directory of the debugger shows a session
(also one whose end atc could not confirm; it removes none), while that directory cannot be read,
while a program named `atc-dev` runs, while another run works on the same directory, and when its
directory or a file in it is a link, holds a file that it did not make, or holds an `atc-dev` that
its records do not name. `--uninstall` also refuses while `atc-dev` is gone but the extension that
it installed is still in VS Code, since without `atc-dev` it cannot ask atc about sessions: it says
how to put `atc-dev` back with `install.py` and then remove both. With neither `atc-dev` nor the
extension, it removes the records and the lock that are left. It checks again right before it
changes anything, but a debug session that starts after that check is not ruled out. There is no
option to skip the checks. It ends no program.

`installed.json` records an install once both atc and the extension were installed: commit,
uncommitted changes, SHA-256 of `atc-dev`, versions, and protocols. `installing.json` marks one
that has not ended; `--status` then says NOT COMPLETE, and running `install.py` again finishes it.
A failed build, VSIX, or `code` lookup changes nothing; a failure after `atc-dev` was replaced says
so and what was changed.

`install_check.py` checks all of this on macOS in isolated directories: a copy of the checkout in a
git repository of its own, its own build, state, `atc-dev` directory, and VS Code profile
(`--extensions-dir`, `--user-data-dir`), failures made from outside, and a comparison of the user's
atc, shell files, VS Code settings and extensions before and after (`python3 -B
tools/debugger-check/install_check.py`, about 4 minutes, the first time longer).

## macOS

Requires the Command Line Tools and Developer mode. `vscode.py` also needs VS Code.

```sh
cargo build --locked
python3 -B tools/debugger-check/check.py            # about 6 minutes
python3 -B tools/debugger-check/vscode.py           # about 2 minutes, opens windows
python3 -B tools/debugger-check/check.py --list
python3 -B tools/debugger-check/vscode.py --images /tmp/images debug_in_the_window
python3 -B tools/debugger-check/vscode.py --installed --atc ~/.local/share/atc-dev/atc-dev debug_in_the_window
```

`--installed` installs the extension in each window's isolated profile from a VSIX (`vsix.py`), as a
user has it, instead of loading it for development.

Some checks run only when they are named (DBG3_DESIGN.md 7.2 and 7.3):

- `vscode.py stop_right_after_the_launch` (S-R): Stop `d` ms after VS Code sends `launch`
  (`--delays`, `--rounds`). Each round is told apart as Stop first, go first, violation, or 判定不能
  (below). Windows has the same check with GDB (`gdb_stop_right_after_the_launch`, below).
- `vscode.py stop_while_macos_asks_then_answer` and `..._then_cancel` (S-G, S-H), and `check.py`
  `r_b_...` to `r_j_...` (R-B to R-J; `check.py --list` names them): by hand, with Developer mode
  disabled, while macOS asks for the password. The person answers or cancels the dialog when asked
  in the terminal. They refuse to start while Developer mode is enabled. R-C and R-F leave a session
  whose end cannot be confirmed: its directory is kept, and named, until the system restarts.
  S-H lets its directory go only once all that it checks has passed, and S-G only once its next
  start has ended as well; until then a failure keeps it. `--report` keeps what they observed.

`python3 -B tools/debugger-check/keep_check.py` checks that last rule for S-G and S-H without the
dialog, VS Code, or a debug session: it runs them, alone and several in a row, through `vscode.py`'s
runner with stand-ins and lets one step fail at a time. It also checks that Ctrl+C at a question
ends the run as Ctrl+C: no line for that check, no next check, and its directory kept.

The session files are watched from outside (`SessionObserver` in `common.py`, about every 2 ms):
each change is an interval between two looks, a directory that cannot be listed for a moment is not
taken for removals, and a file that went with its session is told apart from one that was removed by
itself. On Windows the files are read with a handle that lets atc remove them meanwhile
(`winproc.read_shared`). How the Stop was ordered with the start of the program (`classify_stop`,
rules in [DBG3_C_WINDOWS_TOOLS.md](../../docs/internal/debugger/DBG3_C_WINDOWS_TOOLS.md) 4):

- **violation**: a `go` with `proceed: true` appeared clearly after the `disconnecting` notice of its
  adapter was removed by itself (atc removes a notice only after it has read it). The run stops.
- **go first**: the `go` appeared clearly before that notice appeared, and every notice before it
  was seen and read.
- **Stop first**: no `go` with `proceed: true` for the last run. A `go` that was not seen proves
  nothing by itself: it can come and go with the session between two looks.
- For go first and Stop first, every run that atc printed as "started (process", or whose program
  wrote output ("[N:out]", "[N:err]"), must have a `go` with `proceed: true` that was seen and judged
  before the Stop. Without atc's output, only a violation is final.
- **判定不能**: anything else, such as a `go` between the appearance and the removal of the notice
  (atc can remove a notice later than it reads it, P-1), intervals that overlap or touch, a notice
  that stayed until the end, or a notice or `go` that was not seen or not read. It is counted apart
  and never as passed: a check with such a round ends as INCONCLUSIVE, with exit code 1.

atc itself has nothing for the checks. What the files cannot prove is listed in that document.
`python3 -B tools/debugger-check/observer_check.py` checks the observer, these rules, and the home
directory of each window (below) without atc, VS Code, or a debugger (about 5 s; on Windows also the
reading that lets atc remove a file, and which processes `vscode.py` takes for atc). Only with
`--processes` (Windows) does it start and end real processes, all of them its own; never give it to
changed sources that were not reviewed. Outside of its temporary directories it writes nothing to the
user's home directory, also when `vscode.py` passes the wrong one on: the windows are opened with an
empty directory of the test as the user's home directory, and the stand-in for VS Code refuses every
one outside of its place.

**F-1 (DBG3_DESIGN.md 12.6).** If LLDB starts the program only after atc has ended (a third Ctrl+C
during a slow start, as R-J does), LLDB's `posix_spawn` waits in the kernel for a reader of the
program's output pipes. `ps` (also these checks, which use it) and the adapter host's `kill` wait as
well until lldb-dap is killed. R-J asks before it runs. The run itself may not kill lldb-dap (below):
the person has to.

## Windows

Requires MSYS2's UCRT64 `g++` and `gdb` on `PATH` and VS Code installed for the user
(`%LOCALAPPDATA%\Programs\Microsoft VS Code`, or give `--code`). Run it from PowerShell, not Git
Bash, whose `PATH` gives programs another C++ runtime. Only `vscode.py` runs on Windows; the Rust
tests `gdb_*` in `src/debugger/owner_windows_gdb_tests.rs` play the editor there instead of
`check.py`.

atc chooses GDB on Windows (`adapter::select`), so `vscode.py` uses the `atc.exe` of the repository
(`target\debug\atc.exe`, or `--atc`, which must name an `atc.exe` or an `atc-dev.exe`: under another
name, a process of atc that was left would not be seen). The checks of DBG1-WF were run before
atc chose GDB, with a copy of the sources that differed only in choosing GDB and in two records
for the measurements (DBG1_WINDOWS_SPEC.md 18.2). DBG3-C ran all of them with the unchanged
release build that `install.py` installs (DBG3_C_WINDOWS_RESULTS.md 5). `ATC_WF_TRACE`, which
`--report` reads for the proofs and the replacements of `gdb_measure_ends_and_restarts`, exists
only in such a copy: with a product build those counts stay empty, and the check still requires
that every end was proved.

```powershell
cargo build --locked
python -B tools\debugger-check\vscode.py --report <file.json> --images <directory>
python -B tools\debugger-check\vscode.py --rounds 5 gdb_measure_ends_and_restarts
```

S-R with GDB (DBG3_DESIGN.md 7.5) runs only when it is named, never by default:

```powershell
python -B tools\debugger-check\vscode.py --report <file.json> --delays 0,25,100,400 --rounds 2 gdb_stop_right_after_the_launch
```

Each round starts problem B in one isolated window, and the driver presses Stop `d` ms after VS Code
sent `launch`. The report keeps each round from its start (also when the run is stopped): the
result and why, the session files with their intervals, what VS Code sent and when (Stop, `terminate`,
`disconnect`, and the answer to `launch`, which may come after the Stop), whether the program was
created, let run, and wrote output, and what atc printed, the time from Stop to the end of the
debug session, whether the adapter sent `terminated`, and what is known of the end of the session
(`reclaim`). A violation, an end that atc could not confirm or did not tell, or anything left
running stops the run at once; another end than "ended in the editor" with 0 is recorded and the
next round goes on, and the check fails at the end.

From just before atc starts, the place of the run is kept until the system restarts. It goes again
only once atc said that nothing of the session runs any more ("every process of the session has
ended" or "nothing of the session runs any more") and the run saw nothing of it left; that atc did
not say "could not confirm" is no proof. So Ctrl+C, a timeout, or a failure before that (on
Windows, Ctrl+C during a round reaches the run only once atc has ended) leaves the place, with the
interrupted round recorded as "not known". A round that surely started nothing (atc could not be
started, or ended before it published the session and nothing of one is left) keeps nothing. The
place of a violation stays for a person to look at ("kept for the investigation of a violation");
with an unconfirmed end as well, the restart comes first ("also kept for ..."). A place that stays
holds the rounds in `S-R rounds.json`; when that or `--report` cannot be written, a warning says
why, and the run still ends as it would have (Ctrl+C stays Ctrl+C), with exit code 1 for the
report. The conditions of the formal S-R, which may add rounds for a delay with 判定不能, are in
[DBG3_C_WINDOWS_TOOLS.md](../../docs/internal/debugger/DBG3_C_WINDOWS_TOOLS.md) 11.7, and this
protection in chapter 12.

`--report` writes what the checks observed (the order of VS Code's messages, the standard handles of
the adapter host, the measurements of `gdb_measure_ends_and_restarts`) as JSON. `--scenarios` limits
the measurement to some of `normal`, `children`, `stop_while_running`, `restarts`, and
`restarts_quiet` (the same Restarts with a program that writes nothing), and `--load` to runs without
or with every processor busy. `--daplog <directory>` asks for GDB's own DAP log, which only a build
that reads `ATC_WF_DAPLOG` writes (the scratch build of DBG1-WF; GDB's `set debug dap-log-file`
cannot be used on a Japanese Windows, whose code page cannot write what GDB logs).

`gdb_restart_pressed_again_and_again` accepts that VS Code ends the debug session itself a moment
after Restart is pressed twice or three times in a row, and `gdb_restart_without_an_answer` that a
window keeps the debug session whose Restart GDB never answered: both are limits of VS Code
(DBG1_WINDOWS_SPEC.md 18.8 and 18.9). They still require that atc ends as described and that
nothing is left.

`gdb_the_console_of_the_watch_is_closed` and the other checks whose names have `the_watch` close the
terminal of the TUI (`atc watch`) while it debugs: a console window of the run (`conpty.py`), the
integrated terminal as with its trash can, from PowerShell and from Git Bash, and the whole window.
Each round requires that atc ended within 4 s, that nothing is left, and that the next debugging
starts. The states are those of `WATCH_STATES`: while it prepares, runs, or is stopped, right after
`q`, `Esc`, a second `D`, Stop, or Restart, while a normal test or a Stress Test runs, and with a GDB
that hangs. In `gdb_the_watch_is_closed_while_nobody_answers` the adapter host and VS Code's extension
host hang as well: atc ends within the 4 s, and the next one must refuse to start meanwhile. Run them
also with a directory on `PATH` that has an `iconv.exe` (`--report` tells whether there was one).

`gdb_large_containers_in_the_watch` reads the variables from the screen of the Watch (`conpty.Screen`)
while it debugs containers with 200000 nodes each (`sources/nodes.cpp`), and moves them with the mouse.
It requires that their start and a new `i` do not wait for their end, that no value of another stop is
shown, and that a Stop while the ends are looked for leaves nothing. `--report` has the times.

## Which processes the checks may touch

The checks end, pause, continue, signal, or look into a process only when the system itself proves that
it is of the run. The rules are in `ownership.py`; why, and what is open, is in
[DBG3_C_PROCESS_SAFETY_DESIGN.md](../../docs/internal/debugger/DBG3_C_PROCESS_SAFETY_DESIGN.md) 6.
What `Watcher` remembers, a number, a start time, a name, a parent, or a file of atc only chooses a
process and proves nothing.

| | Windows (`winproc.py`) | macOS (`macproc.py`) |
| --- | --- | --- |
| Proof | A member of the job that this run made, asked through the handle that is then used | A child that this run started with `Popen` and has not waited for |
| Covers | Everything that the run started, also indirectly | Only `atc`, VS Code, and the adapter host of `check.py` |
| Refused | No job, another job, access denied, older than the run, another start time, anything not told | Every other process, also `lldb-dap`, `debugserver`, the guards, the program, and VS Code's extension host |

- Of several processes, all are proven first. When one is not, none is touched (NotOwned).
- At the end of a check, processes that are not proven get 10 s to end by themselves. If one still
  runs, nothing is ended, the reason is told, the place is kept ("kept for the processes that were not
  ended"), the check fails, and the run stops. On Windows the job then ends what is left when the
  run ends. On macOS it keeps running, and a person has to look at the numbers that were told.
- A refusal never takes the place of the failure or the Ctrl+C that ended a check.

On macOS, the checks that have to signal something else than such a child are refused before they
start. They count as failed when they are named, and are listed at the end otherwise. `--list` of
`check.py` marks its own.

- `check.py` (11 of 56): `an_adapter_that_does_not_answer`, `stop_in_the_editor_without_an_answer`,
  `a_debug_server_that_does_not_answer`, `the_adapter_is_killed`, `one_half_of_the_guard_is_killed`,
  `the_debug_server_is_killed`, `no_session_starts_while_descendants_of_an_earlier_one_run`,
  `a_descendant_that_leaves_the_group_is_a_known_limit`,
  `an_adapter_that_ends_before_it_starts_anything`,
  `an_adapter_that_disappears_during_a_slow_creation`, `a_stream_that_is_replaced_by_a_file`
- `vscode.py` (4 of 14): `stop_in_the_window_without_an_answer`, `the_extension_host_is_killed`,
  `failures_while_the_window_starts_the_program`, `a_source_that_is_saved_before_the_window_answers`

`python3 -B tools/debugger-check/safety_check.py` checks all this on both systems without a real
process (about 10 s): it first takes every operation on processes away from itself
(`no_processes.py`). It also lists every place in the tools that operates on a process; a new one
fails until it is judged. A mutation test of these rules must not be run in the user's environment
([AGENTS.md](../../AGENTS.md)).

## What is kept apart from the user's VS Code

Every check of `vscode.py` runs the installed VS Code itself, with directories of its own in the
temporary directory of the check. The user's VS Code may stay open meanwhile (tried on Windows).

| Own directory | Given with | Keeps apart |
| --- | --- | --- |
| Profile, for each window | `--user-data-dir` | Settings, state, and workspaces |
| Extensions, for each window | `--extensions-dir` | Installed extensions |
| Home directory, for each window | Windows `USERPROFILE`, `HOMEDRIVE`, `HOMEPATH`; macOS `HOME` | `~/.vscode/argv.json`, `~/.vscode-shared` (recent folders and trusted workspaces of all profiles), `~/.copilot`, and what atc, the debugger, and the program that this VS Code starts look for there |
| State and configuration of atc | Windows `LOCALAPPDATA`, `APPDATA`; macOS `XDG_*` | The user's sessions, records, and `config.toml` |

VS Code writes `argv.json` and `~/.vscode-shared` whatever its profile is: soon after a window is open,
it sets `enable-crash-reporter` from the telemetry setting, which is off in these windows. Before the
home directory was separate, the checks changed the user's value from `true` to `false`, and left
their folders in the user's shared storage. Variables whose names begin with `VSCODE_` are not passed on,
since some of them name directories that come before the home directory.

The recent folders in the menu of the taskbar icon (Windows' jump list) stayed as they were in the checks on
Windows, although VS Code writes that list at every start.

Each window has to show that it uses its home directory: `enable-crash-reporter` must appear in the
`argv.json` there, and `.vscode-shared` must exist. When one is missing, or VS Code does not answer and
made no `argv.json` there, the check fails, the run stops, and the checks that were not run are named.
This sees it only afterwards. It cannot prevent the first writing, for example after an update of VS Code
that decides otherwise about these places.

What is not kept apart:

- `vscode:` links on Windows. Every start registers the `Code.exe` that runs, which is the same value for
  the user's own one. Another one given with `--code` changes it.
- An atc that a check starts as a command, not from VS Code, reads the names in the user's
  `~/.vscode/extensions` to choose its advice. It writes nothing there.
- Updates. While an update of the user's VS Code is waiting, the windows of the checks do not start either.
  The directory of the update (`%TEMP%\vscode-stable-user-x64`) is shared, and a start removes the file
  `session-ending.flag` in it. The windows of the checks never update VS Code.

A portable VS Code cannot be given with `--code`: its own `data` directory comes before the home
directory, so the run stops.

Known limits. They come from reading the code of VS Code 1.151.1 and were not tried:

- VS Code Insiders cannot be given with `--code` either. The name of the directory in the home directory
  belongs to the build, and Insiders is known to use `.vscode-insiders` (its files were not looked at),
  while the check of each window looks for `.vscode`. So the run most likely stops, although the window is
  kept apart.
- On Windows, a `HOME` that the user has set is passed on as it is. A few parts of VS Code look at it
  before `USERPROFILE`, such as the one that chooses where a terminal of its agent host starts. No part was
  found that writes there. `HOME` was not set on the computer on which the checks ran.

What was compared on Windows is in [DBG3_DESIGN.md](../../docs/internal/debugger/DBG3_DESIGN.md) 18.1.
On macOS none of this was run yet; what has to be looked at there is in the same section.

## Files

| File | Role |
| --- | --- |
| `install.py` | Personal install, update, `--status`, and `--uninstall` (above) |
| `install_check.py` | macOS: `install.py` in isolated directories, with failures made from outside |
| `keep_check.py` | When S-G and S-H of `vscode.py` keep their directory, and how its runner ends on Ctrl+C, with stand-ins for the dialog, the window, and the session |
| `observer_check.py` | Both systems: the observer of session files and the rules of `classify_stop` on records made by hand, the tally and the whole flow of S-R with stand-ins for VS Code and atc (how it ends, which places it keeps, also when a failure or Ctrl+C ends a round before atc's end was read, and what a report that cannot be written changes), that every VS Code of `vscode.py` gets a home directory of its own and that a window that does not use it stops the run, and on Windows the reading that lets atc remove a file, and which processes `vscode.py` takes for atc (with real processes only with `--processes`) |
| `safety_check.py` | Both systems: the rules of `ownership.py`, the gates of `winproc.py` and `macproc.py`, how a place is closed, and how the runners end, with made-up processes only |
| `no_processes.py` | Takes away every operation on processes, for the checks that need none (`safety_check.py`, `observer_check.py`, `keep_check.py`) |
| `vsix.py` | Packs `extensions/vscode` (or the driver) as a VSIX, for `install.py` and `vscode.py --installed` |
| `check.py` | macOS: the real command, adapter host, launch hook, guard, and `lldb-dap`, with a stand-in for the editor. Normal sessions, Restart, every way to end, and failures |
| `vscode.py` | The same with the extension in a real VS Code window. On Windows: GDB, Restart and its gap, every way to end of DBG1_WINDOWS_SPEC.md 2, the integrated terminal, an extension host that VS Code starts again, several windows, and measurements |
| `common.py` | The isolated Contest, processes, and the stand-in, which uses the configuration of `extensions/vscode/lib/adapters.js`. The observer of session files (`SessionObserver`, `classify_stop`) and the prompts of the checks by hand |
| `ownership.py` | Which processes may be touched: the decision alone, from facts, without touching any |
| `winproc.py` | Windows: the process table with start times, the job of the run, and ending, pausing, or looking at processes that are proven to be in it. Reading a file that others may remove meanwhile |
| `macproc.py` | macOS: the process table, and the only signals by number, to children that the run still holds |
| `driver/` | A development extension that presses VS Code's buttons for `vscode.py` (also Stop a given time after a request, `stopAfter`) and logs what VS Code does with debug adapters, and for which session of atc |
| `cdp.js` | Reads and photographs the isolated window through its debugging port on `127.0.0.1` |
| `sources/` | The debugged programs (on Windows also `spawn_windows.cpp`, `crash.cpp`, `spin.cpp`, and `stdio_probe.cpp`, a stand-in for atc that records the standard handles that VS Code gives the adapter host) |

Every check uses a new temporary directory for the Contest, the state and configuration of atc,
and the VS Code profile, and removes it. The user's atc state is not used: on Windows `%LOCALAPPDATA%`
and `%APPDATA%` point into that directory for atc and for the VS Code that the check starts. What this
covers for VS Code, and what not, is above. Every wait has a time limit, a check fails if a running process
or a session file is left, and only processes that are proven to be of the run are signalled (above).
On Windows the run first joins a job of its own that ends everything that it started when the run
ends.

Ended processes that stay in the process table (zombies, macOS only) are counted apart from running
ones, and every check expects an exact number of them. A check that halts or kills `lldb-dap` or
`debugserver` leaves one: macOS does not reap a traced program whose debug server was killed. It
holds no memory and goes away with the next boot. These checks were skipped unless they were named or
`--all` was given; now they are refused with the others above.
