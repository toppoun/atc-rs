//! Apple's `lldb-dap`.
//!
//! It ignores the `stdio` setting of newer versions, and it handles Restart inside the same
//! process by running `launchCommands` again. The launch hook therefore does both: it asks
//! the owner for a new generation and starts the program with the streams of it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::child_process;
use crate::debugger::types::DebuggerError;
use crate::runner::{self, ExecutionOutcome};

pub(super) const LAUNCH_HOOK: &str = include_str!("lldb_launch.py");

const TOOL_TIMEOUT: Duration = Duration::from_secs(20);

const INSTALL: &str =
    "install the Command Line Tools with `xcode-select --install` and run the command again";

/// LLDB reports this instead of an exit code when it lost the program, for example because
/// its debug server crashed. A program on macOS cannot end with a negative code.
pub(super) const LOST_PROGRAM: i64 = -1;

pub(super) fn locate() -> Result<PathBuf, DebuggerError> {
    // `xcrun` offers to install the tools in a dialog when there are none; ask first.
    run("/usr/bin/xcode-select", &["-p"]).map_err(|_| {
        DebuggerError::Environment(format!(
            "the debugger needs Apple's Command Line Tools, which were not found; {INSTALL}"
        ))
    })?;
    let path = run("/usr/bin/xcrun", &["-f", "lldb-dap"])
        .map(|output| PathBuf::from(output.trim_end_matches('\n')))
        .ok()
        .filter(|path| path.is_absolute() && path.is_file());
    path.ok_or_else(|| {
        DebuggerError::Environment(format!(
            "`lldb-dap` was not found in the selected developer directory; {INSTALL}"
        ))
    })
}

/// Debugging needs Developer Mode or an authorization, which macOS asks for in a dialog.
pub(super) fn permission_warning() -> Option<String> {
    let mut command = Command::new("/usr/sbin/DevToolsSecurity");
    command
        .arg("-status")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Started and waited for apart: other children can be started while this one runs.
    let output = child_process::spawn(&mut command)
        .and_then(|child| child.wait_with_output())
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .contains("disabled")
        .then(|| {
            "Developer mode is disabled, so macOS may ask for a password before the program \
             starts. `sudo DevToolsSecurity -enable` turns it on (atc does not change it)."
                .to_owned()
        })
}

fn run(program: &str, arguments: &[&str]) -> Result<String, ()> {
    let arguments = arguments.iter().map(Into::into).collect::<Vec<_>>();
    let result = runner::execute_in(
        Path::new(program),
        &arguments,
        "",
        TOOL_TIMEOUT,
        Path::new("/"),
    )
    .map_err(|_| ())?;
    match result.outcome {
        ExecutionOutcome::Exited(status) if status.success() => Ok(result.stdout),
        _ => Err(()),
    }
}
