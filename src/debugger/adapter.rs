//! Debug adapters: which one serves a language on this system, what it needs, and how it
//! is told to start a program.
//!
//! The choice depends on the language and the system together. The rest of the debugger
//! only passes an [`AdapterKind`] around.

use super::types::DebuggerError;
use crate::language::Language;

#[cfg(windows)]
mod gdb;
#[cfg(target_os = "macos")]
mod lldb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdapterKind {
    /// Apple's `lldb-dap` from the Command Line Tools or Xcode.
    LldbDap,
    /// GDB's own debug adapter (DBG1_WINDOWS_SPEC.md 1).
    #[cfg(windows)]
    Gdb,
}

impl AdapterKind {
    /// The name in a request. An editor extension maps it to a launch configuration.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::LldbDap => "lldb-dap",
            #[cfg(windows)]
            Self::Gdb => "gdb",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        (name == Self::LldbDap.name()).then_some(Self::LldbDap)
    }

    pub(super) fn restarts(self) -> Restarts {
        match self {
            Self::LldbDap => Restarts::WithinAdapter,
            #[cfg(windows)]
            Self::Gdb => Restarts::NewAdapter,
        }
    }
}

/// What becomes of the adapter when the user restarts the program. The state of a session
/// depends on this and on nothing else about its adapter or the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Restarts {
    /// It starts the program again itself. One adapter runs every generation of a session.
    WithinAdapter,
    /// The editor ends it and starts another one. Each adapter runs one generation. GDB works
    /// like this.
    #[cfg_attr(all(not(test), not(windows)), allow(dead_code))]
    NewAdapter,
}

/// The adapter for programs in `language` on this system.
pub(super) fn select(language: Language) -> Result<AdapterKind, DebuggerError> {
    match language {
        Language::Cpp if cfg!(target_os = "macos") => Ok(AdapterKind::LldbDap),
        #[cfg(windows)]
        Language::Cpp => Ok(AdapterKind::Gdb),
        #[cfg(not(windows))]
        Language::Cpp => Err(DebuggerError::Unsupported(
            super::wording::UNAVAILABLE.into(),
        )),
        Language::Python => Err(DebuggerError::Unsupported(
            "the interactive debugger supports only C++ sources for now".into(),
        )),
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{AdapterKind, DebuggerError, lldb};
    use crate::debugger::store::SessionDir;
    use crate::debugger::types::{AdapterInstanceId, Nonce, SessionId};

    /// Finds the adapter's executable. Only this function decides it; a request never does.
    pub(in crate::debugger) fn locate(kind: AdapterKind) -> Result<PathBuf, DebuggerError> {
        match kind {
            AdapterKind::LldbDap => lldb::locate(),
        }
    }

    /// Checks what this adapter needs and returns warnings for the user.
    pub(in crate::debugger) fn check_environment(
        kind: AdapterKind,
    ) -> Result<Vec<String>, DebuggerError> {
        match kind {
            AdapterKind::LldbDap => {
                lldb::locate()?;
                Ok(lldb::permission_warning().into_iter().collect())
            }
        }
    }

    /// The script that the adapter runs for every start of the program.
    pub(in crate::debugger) fn launch_hook(kind: AdapterKind) -> &'static str {
        match kind {
            AdapterKind::LldbDap => lldb::LAUNCH_HOOK,
        }
    }

    /// Whether the adapter says with this "exit code" that it lost the program, so that nobody
    /// knows how the program ended.
    pub(in crate::debugger) fn lost_its_program(kind: AdapterKind, exit_code: i64) -> bool {
        match kind {
            AdapterKind::LldbDap => exit_code == lldb::LOST_PROGRAM,
        }
    }

    /// What the hook needs to know. The hook removes these variables from the environment of
    /// the program. `end` is an inherited descriptor: its end of file asks the hook to end
    /// the program in a way that leaves nothing behind.
    pub(in crate::debugger) fn hook_environment(
        session: &SessionId,
        adapter: AdapterInstanceId,
        nonce: &Nonce,
        directory: &SessionDir,
        hook: &str,
        atc: &Path,
        end: i32,
    ) -> Vec<(&'static str, OsString)> {
        vec![
            ("ATC_DEBUGGER_SESSION", session.as_str().into()),
            ("ATC_DEBUGGER_SESSION_DIR", directory.root.path().into()),
            ("ATC_DEBUGGER_ADAPTER", adapter.to_string().into()),
            ("ATC_DEBUGGER_ADAPTER_NONCE", nonce.as_str().into()),
            (
                "ATC_DEBUGGER_HOOK",
                directory.adapters.file(hook).into_os_string(),
            ),
            ("ATC_DEBUGGER_ATC", atc.into()),
            ("ATC_DEBUGGER_END", end.to_string().into()),
        ]
    }
}

#[cfg(target_os = "macos")]
pub(super) use system::{
    check_environment, hook_environment, launch_hook, locate, lost_its_program,
};

/// Windows has GDB.
#[cfg(windows)]
mod system {
    use super::{AdapterKind, DebuggerError, gdb};

    /// Finds the adapter for programs that `compiler` builds, and checks what it can do, before
    /// anything is made. `is_cancelled` ends the check early.
    pub(in crate::debugger) fn check_environment(
        kind: AdapterKind,
        compiler: &str,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<gdb::Gdb, DebuggerError> {
        match kind {
            AdapterKind::Gdb => gdb::check(compiler, is_cancelled),
            // `select` never chooses it on Windows.
            AdapterKind::LldbDap => Err(DebuggerError::Unsupported(
                "the debugger runs GDB on Windows, not lldb-dap".into(),
            )),
        }
    }

    /// GDB has no exit code that means that it lost its program: a program can end with any code,
    /// also a negative one, and GDB reports nothing when it fails itself (DBG1_WINDOWS_SPEC.md 2.1).
    pub(in crate::debugger) fn lost_its_program(_kind: AdapterKind, _exit_code: i64) -> bool {
        false
    }
}

#[cfg(windows)]
pub(super) use system::{check_environment, lost_its_program};

#[cfg(windows)]
pub(super) use gdb::{
    GdbRecord, RECORD as GDB_RECORD, arguments as gdb_arguments,
    hook_environment as gdb_hook_environment, launch_hook as gdb_launch_hook,
    path_with as gdb_path_with, recorded_program as recorded_gdb,
};

#[cfg(all(test, windows))]
pub(super) use gdb::{
    HOOK_FAILED,
    tests::{
        launch_hook_body as gdb_launch_hook_body, launch_hook_with as gdb_launch_hook_with,
        launch_hook_with_steps as gdb_launch_hook_with_steps,
        launch_hook_with_values as gdb_launch_hook_with_values,
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    /// C++ has lldb-dap on macOS and GDB on Windows. Python has no adapter anywhere, and other
    /// systems have none for any language.
    #[test]
    fn the_adapter_depends_on_language_and_system() {
        assert!(matches!(
            select(Language::Python),
            Err(DebuggerError::Unsupported(message)) if message.contains("only C++")
        ));
        // The name is what the editor extension maps to a launch configuration.
        #[cfg(target_os = "macos")]
        {
            let kind = select(Language::Cpp).unwrap();
            assert_eq!(kind, AdapterKind::LldbDap);
            assert_eq!(
                (kind.name(), kind.restarts()),
                ("lldb-dap", Restarts::WithinAdapter)
            );
        }
        #[cfg(windows)]
        {
            let kind = select(Language::Cpp).unwrap();
            assert_eq!(kind, AdapterKind::Gdb);
            assert_eq!(
                (kind.name(), kind.restarts()),
                ("gdb", Restarts::NewAdapter)
            );
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        assert!(matches!(
            select(Language::Cpp),
            Err(DebuggerError::Unsupported(message)) if message.contains("macOS and Windows")
        ));
    }

    #[test]
    fn only_known_adapter_names_are_read() {
        assert_eq!(
            AdapterKind::from_name("lldb-dap"),
            Some(AdapterKind::LldbDap)
        );
        for name in ["", "/bin/sh", "LLDB-DAP", "gdb"] {
            assert_eq!(AdapterKind::from_name(name), None);
        }
    }
}
