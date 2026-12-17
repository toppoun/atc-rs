//! What the user is told about the operating system. The same situations exist on every system
//! with a debugger; only the advice differs.

use std::path::Path;

/// Shown where there is no debugger yet.
#[cfg(not(windows))]
pub(crate) const UNAVAILABLE: &str =
    "the interactive debugger is available only on macOS and Windows for now";

#[derive(Debug, Clone, Copy)]
pub(crate) struct System {
    name: &'static str,
    /// What a restart has to be, if that is not obvious.
    restart: &'static str,
}

const MACOS: System = System {
    name: "macOS",
    restart: "",
};

const WINDOWS: System = System {
    name: "Windows",
    // With fast startup, the system that was shut down goes on afterwards.
    restart: " (Restart, not Shut down)",
};

/// The system that this atc runs on.
pub(crate) const SYSTEM: System = if cfg!(windows) { WINDOWS } else { MACOS };

impl System {
    /// What to do about a session that is not confirmed to have ended. Always safe: no process
    /// outlives a restart, and the sessions of the system before it are recognized.
    pub(crate) fn how_to_recover(self) -> String {
        let Self { name, restart } = self;
        format!(
            "If that does not change by itself, restart {name}{restart}. The next start of the \
             debugger then removes the files."
        )
    }

    /// The same for a session that this version of atc does not recognize after a restart
    /// either.
    pub(crate) fn how_to_remove(self, directory: &Path) -> String {
        let Self { name, restart } = self;
        format!(
            "Restart {name}{restart}, so that nothing of it can run. Its files are not removed by \
             this version of atc; after the restart, remove them yourself: {}",
            directory.display()
        )
    }

    /// The same when not even a later session can notice it.
    pub(crate) fn how_to_be_safe(self) -> String {
        let Self { name, restart } = self;
        format!(
            "A later debug session cannot notice this. Restart {name}{restart} before you start one."
        )
    }

    /// Ended processes that nobody can remove from the process table.
    pub(crate) fn process_table(self) -> String {
        format!("stay in the process table until {} restarts", self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_advice_for_macos_is_complete() {
        assert_eq!(
            MACOS.how_to_recover(),
            "If that does not change by itself, restart macOS. The next start of the debugger then \
             removes the files."
        );
        assert_eq!(
            MACOS.how_to_remove(Path::new("/s/a")),
            "Restart macOS, so that nothing of it can run. Its files are not removed by this \
             version of atc; after the restart, remove them yourself: /s/a"
        );
        assert_eq!(
            MACOS.how_to_be_safe(),
            "A later debug session cannot notice this. Restart macOS before you start one."
        );
        assert_eq!(
            MACOS.process_table(),
            "stay in the process table until macOS restarts"
        );
    }

    #[test]
    fn no_advice_names_another_system() {
        let advice = [
            WINDOWS.how_to_recover(),
            WINDOWS.how_to_remove(Path::new("s")),
            WINDOWS.how_to_be_safe(),
        ];
        for text in advice {
            assert!(!text.contains("macOS"), "{text}");
            assert!(
                text.contains("estart Windows (Restart, not Shut down)"),
                "{text}"
            );
        }
        let this = if cfg!(windows) { "Windows" } else { "macOS" };
        assert_eq!(SYSTEM.name, this);
    }
}
