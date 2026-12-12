# atc Debugger for VS Code (development version)

Runs debug sessions that `atc debugger start` requests in VS Code's debug UI. It is only needed for
the debugger; every other `atc` command works without it. macOS only. Not published.

To use it from a copy of this repository, open the Workspace or the Contest directory with the
extension loaded, set breakpoints, and start a session from a terminal:

```sh
code --extensionDevelopmentPath="$PWD/extensions/vscode" <contest directory>
atc debugger start A --sample 1
```

If VS Code does not find `atc`, set `atc.executablePath` in the user settings to its absolute path.

| File | Role |
| --- | --- |
| `extension.js` | Activation |
| `lib/receiver.js` | Registration, requests, claim, start, notices, stop |
| `lib/adapters.js` | Launch configuration of each kind of debug adapter |
| `lib/protocol.js` | The files exchanged with atc (`src/debugger/bridge.rs` defines them) |

Tests: `node --test` in this directory. There are no dependencies and no build step.
