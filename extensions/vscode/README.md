# atc Debugger for VS Code (development version)

Runs debug sessions that `atc debugger start` requests in VS Code's debug UI. It is only needed for
the debugger; every other `atc` command works without it. macOS and Windows. Not published.

On Windows, `atc debugger start` still refuses to start a session. The checks with a real VS Code
were done in DBG1-WF (`docs/internal/debugger/DBG1_WF_WINDOWS_RESULTS.md`); the debugger is enabled
there only after the macOS regression and a final review. The extension itself already runs there.

To use it from a copy of this repository, open the Workspace or the Contest directory with the
extension loaded, set breakpoints, and start a session from a terminal:

```sh
code --extensionDevelopmentPath="$PWD/extensions/vscode" <contest directory>
atc debugger start A --sample 1
```

If VS Code does not find `atc`, set `atc.executablePath` in the user settings to its absolute path.
On Windows the extension needs `atc` as soon as it starts, to find the state of the debugger
(`atc debugger state`): it says so in its output ("atc Debugger") and starts once the setting is
changed, also when it was changed while the extension started. If it cannot start for another
reason, it says so there and tries again after a while. Open the contest at its real path there, not
through a junction or a substituted drive: GDB cannot map the paths of breakpoints.

| File | Role |
| --- | --- |
| `extension.js` | Activation |
| `lib/receiver.js` | State directory, registration, requests, claim, start, notices, stop |
| `lib/adapters.js` | Launch configuration of each kind of debug adapter (`lldb-dap` on macOS, `gdb` on Windows) |
| `lib/protocol.js` | The files exchanged with atc (`src/debugger/bridge.rs` defines them) |
| `test-support/` | A fake VS Code API and a fake `atc` (a copy of Node.js) for the tests |

Tests: `node --test` in this directory, on macOS and Windows. There are no dependencies and no
build step.
