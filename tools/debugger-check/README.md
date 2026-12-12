# Debugger checks (macOS)

Developer tool that runs `atc debugger start` end to end. What it has confirmed is recorded in
[docs/internal/debugger/DBG1_MACOS_RESULTS.md](../../docs/internal/debugger/DBG1_MACOS_RESULTS.md).
Requires macOS with the Command Line Tools, Developer mode, Python 3, and Node.js 22 (standard
libraries only). `vscode.py` also needs VS Code.

```sh
cargo build --locked
python3 -B tools/debugger-check/check.py            # about 6 minutes
python3 -B tools/debugger-check/vscode.py           # about 2 minutes, opens windows
python3 -B tools/debugger-check/check.py --list
python3 -B tools/debugger-check/vscode.py --images /tmp/images debug_in_the_window
```

| File | Role |
| --- | --- |
| `check.py` | The real command, adapter host, launch hook, guard, and `lldb-dap`, with a stand-in for the editor. Normal sessions, Restart, every way to end, and failures |
| `vscode.py` | The same with the extension in a real VS Code window |
| `common.py` | The isolated Contest, processes, and the stand-in, which uses the configuration of `extensions/vscode/lib/adapters.js` |
| `driver/` | A development extension that presses VS Code's buttons for `vscode.py` |
| `cdp.js` | Reads and photographs the isolated window through its debugging port on `127.0.0.1` |
| `sources/` | The debugged programs |

Every check uses a new temporary directory for the Contest, the state and configuration of atc,
and the VS Code profile, and removes it. The user's atc state, VS Code, settings, and extensions
are not used. Every wait has a time limit, a check fails if a running process or a session file is
left, and only processes that the run started are signalled.

Ended processes that stay in the process table (zombies) are counted apart from running ones, and
every check expects an exact number of them. A check that halts or kills `lldb-dap` or
`debugserver` leaves one: macOS does not reap a traced program whose debug server was killed. It
holds no memory and goes away with the next boot. These checks are skipped, and named at the end,
unless they are asked for by name or with `--all`.
