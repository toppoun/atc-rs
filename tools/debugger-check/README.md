# Debugger checks (macOS and Windows)

Developer tool that runs `atc debugger start` end to end. What it has confirmed is recorded in
[docs/internal/debugger/DBG1_MACOS_RESULTS.md](../../docs/internal/debugger/DBG1_MACOS_RESULTS.md)
(macOS) and [docs/internal/debugger/DBG1_WF_WINDOWS_RESULTS.md](../../docs/internal/debugger/DBG1_WF_WINDOWS_RESULTS.md)
(Windows). Python 3 and Node.js 22 or later (standard libraries only) are needed on both systems.

## macOS

Requires the Command Line Tools and Developer mode. `vscode.py` also needs VS Code.

```sh
cargo build --locked
python3 -B tools/debugger-check/check.py            # about 6 minutes
python3 -B tools/debugger-check/vscode.py           # about 2 minutes, opens windows
python3 -B tools/debugger-check/check.py --list
python3 -B tools/debugger-check/vscode.py --images /tmp/images debug_in_the_window
```

## Windows

Requires MSYS2's UCRT64 `g++` and `gdb` on `PATH` and VS Code installed for the user
(`%LOCALAPPDATA%\Programs\Microsoft VS Code`, or give `--code`). Run it from PowerShell, not Git
Bash, whose `PATH` gives programs another C++ runtime. Only `vscode.py` runs on Windows; the Rust
tests `gdb_*` in `src/debugger/owner_windows_gdb_tests.rs` play the editor there instead of
`check.py`.

atc chooses GDB on Windows (`adapter::select`), so `vscode.py` uses the `atc.exe` of the repository
(`target\debug\atc.exe`, or `--atc`). The checks of DBG1-WF were run before that, with a copy of
the sources that differed only in choosing GDB and in two records for the measurements
(DBG1_WINDOWS_SPEC.md 18.2). A run with the atc of the repository on Windows is still to be done
(DBG1_WINDOWS_SPEC.md 19). `ATC_WF_TRACE`, which `--report` reads for the proofs and the
replacements of `gdb_measure_ends_and_restarts`, exists only in such a copy: with the atc of the
repository those counts stay empty, and the check still requires that every end was proved.

```powershell
cargo build --locked
python -B tools\debugger-check\vscode.py --report <file.json> --images <directory>
python -B tools\debugger-check\vscode.py --rounds 5 gdb_measure_ends_and_restarts
```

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

## Files

| File | Role |
| --- | --- |
| `check.py` | macOS: the real command, adapter host, launch hook, guard, and `lldb-dap`, with a stand-in for the editor. Normal sessions, Restart, every way to end, and failures |
| `vscode.py` | The same with the extension in a real VS Code window. On Windows: GDB, Restart and its gap, every way to end of DBG1_WINDOWS_SPEC.md 2, the integrated terminal, an extension host that VS Code starts again, several windows, and measurements |
| `common.py` | The isolated Contest, processes, and the stand-in, which uses the configuration of `extensions/vscode/lib/adapters.js` |
| `winproc.py` | Windows: the process table with start times, the job of the run, and ending, pausing, or looking at one process of it |
| `driver/` | A development extension that presses VS Code's buttons for `vscode.py` and logs what VS Code does with debug adapters |
| `cdp.js` | Reads and photographs the isolated window through its debugging port on `127.0.0.1` |
| `sources/` | The debugged programs (on Windows also `spawn_windows.cpp`, `crash.cpp`, `spin.cpp`, and `stdio_probe.cpp`, a stand-in for atc that records the standard handles that VS Code gives the adapter host) |

Every check uses a new temporary directory for the Contest, the state and configuration of atc,
and the VS Code profile, and removes it. The user's atc state, VS Code, settings, and extensions
are not used: on Windows `%LOCALAPPDATA%` and `%APPDATA%` point into that directory for atc and for
the VS Code that the check starts. Every wait has a time limit, a check fails if a running process
or a session file is left, and only processes that the run started are signalled. On Windows the
run first joins a job of its own that ends everything that it started when the run ends, and a
process is only ended, paused, or looked at when it still has the start time that the run saw and
is in that job.

Ended processes that stay in the process table (zombies, macOS only) are counted apart from running
ones, and every check expects an exact number of them. A check that halts or kills `lldb-dap` or
`debugserver` leaves one: macOS does not reap a traced program whose debug server was killed. It
holds no memory and goes away with the next boot. These checks are skipped, and named at the end,
unless they are asked for by name or with `--all`.
