# atc Debugger for VS Code (development version)

Runs debug sessions of atc in VS Code's debug UI: select a sample in Watch and press `D`, or run
`atc debugger start`. It is only needed for the debugger; everything else in atc works without it.
macOS and Windows. Not published.

On Windows atc debugs C++ with GDB. The checks with a real VS Code were done in DBG1-WF
(`docs/internal/debugger/DBG1_WF_WINDOWS_RESULTS.md`), with a build of atc that chose GDB before the
repository did; the limits that remain are in `docs/internal/debugger/DBG1_WINDOWS_SPEC.md` 19.

For everyday use, install it together with the atc of the same checkout. In the root of a copy of
this repository:

```sh
python3 -B tools/debugger-check/install.py               # install, or update after git pull
python3 -B tools/debugger-check/install.py --status      # what is installed
python3 -B tools/debugger-check/install.py --uninstall   # remove it again
```

(On Windows: `python -B tools\debugger-check\install.py`.) It builds atc in release as `atc-dev` in
a directory of its own (macOS `~/.local/share/atc-dev`, Windows `%LOCALAPPDATA%\atc-dev`) and installs
the extension in VS Code's default profile. The stable `atc` stays as it is. Then, once, set
`atc.executablePath` in the VS Code user settings to the path of `atc-dev` that it prints; after each
install, reload the VS Code windows (Developer: Reload Window). Quit `atc-dev` and VS Code before an
update. Open the Workspace or the Contest directory in VS Code (a trusted folder: the extension does
not run in Restricted Mode) and set breakpoints. Then open the Contest in `atc-dev`, select a sample
in Watch, and press `D`. Or start a session from a terminal in the Contest:

```sh
~/.local/share/atc-dev/atc-dev debugger start A --sample 1
```

`tools/debugger-check/README.md` says what the script refuses and why. For development of the
extension itself, load it from the checkout instead, with an atc of the same checkout:

```sh
code --extensionDevelopmentPath="$PWD/extensions/vscode" <contest directory>
atc debugger start A --sample 1   # or select a sample in Watch and press D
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
