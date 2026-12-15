//! Whether an editor can take a debug session. Asked only when a session is started.
//!
//! The extension is an optional dependency of the debugger alone: nothing else in atc looks
//! for it, and it is never installed or updated from here. What is specific to VS Code
//! stays in this file and in `extensions/vscode`.

use std::fmt;
use std::path::{Path, PathBuf};

use super::bridge::{EditorRegistration, PROTOCOL};
use super::store::PrivateDir;

/// The installed directory is `<publisher>.<name>-<version>`.
const EXTENSION: &str = "toppoun.atc-debugger";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorUnavailable {
    /// No running extension, and none in VS Code's own extension directory.
    NotInstalled,
    /// Installed, but no VS Code window runs it.
    NotRunning,
    /// Running, but no window shows the contest directory.
    OtherWorkspace { contest: PathBuf },
    /// A window shows the contest directory, but its extension speaks another version.
    Incompatible { extension: String, protocol: u32 },
}

impl fmt::Display for EditorUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => formatter.write_str(concat!(
                "the atc debugger extension for VS Code was not found\n",
                "The debugger needs it; every other atc command works without it.\n",
                "It is not published yet. From a copy of the atc-rs repository, open your ",
                "contest with:\n",
                "  code --extensionDevelopmentPath=<atc-rs>/extensions/vscode <contest directory>\n",
                "Then run this command again.",
            )),
            Self::NotRunning => {
                formatter.write_str(concat!(
                    "the atc debugger extension is installed, but no VS Code window is running it\n",
                    "Open the contest directory in VS Code, trust the workspace, and run this ",
                    "command again.",
                ))?;
                // There the extension runs atc to find the state of the debugger, and it cannot
                // register without it (DBG1_WINDOWS_SPEC.md 8.1).
                #[cfg(windows)]
                formatter.write_str(concat!(
                    "\nIf VS Code cannot find atc, the extension says so in its output ",
                    "(\"atc Debugger\"): set \"atc.executablePath\" in the VS Code user settings to ",
                    "the absolute path of atc.exe, then run this command again.",
                ))?;
                Ok(())
            }
            Self::OtherWorkspace { contest } => write!(
                formatter,
                "no VS Code window with the atc debugger extension shows this contest\n\
                 Open {} (or a folder that contains it) in VS Code and run this command again.",
                contest.display()
            ),
            Self::Incompatible {
                extension,
                protocol,
            } => write!(
                formatter,
                "the atc debugger extension {extension} does not match this atc (protocol \
                 {protocol}, expected {PROTOCOL})\n\
                 Update atc and the extension to versions that belong together."
            ),
        }
    }
}

/// Finds a running extension whose window shows `contest`. A registration is only a hint:
/// the session itself waits for a claim.
pub(super) fn check(
    editors: &PrivateDir,
    contest: &Path,
    is_running: impl Fn(i32) -> bool,
    is_installed: impl FnOnce() -> bool,
) -> Result<(), EditorUnavailable> {
    let registrations = registrations(editors)
        .into_iter()
        .filter(|registration| is_running(registration.pid))
        .collect::<Vec<_>>();
    if registrations.is_empty() {
        return Err(if is_installed() {
            EditorUnavailable::NotRunning
        } else {
            EditorUnavailable::NotInstalled
        });
    }
    let showing = registrations
        .iter()
        .filter(|registration| {
            registration
                .workspace_folders
                .iter()
                .any(|folder| contest.starts_with(folder))
        })
        .collect::<Vec<_>>();
    let Some(first) = showing.first() else {
        return Err(EditorUnavailable::OtherWorkspace {
            contest: contest.to_path_buf(),
        });
    };
    if showing
        .iter()
        .any(|registration| registration.protocol == PROTOCOL)
    {
        return Ok(());
    }
    Err(EditorUnavailable::Incompatible {
        extension: first.version.clone(),
        protocol: first.protocol,
    })
}

fn registrations(editors: &PrivateDir) -> Vec<EditorRegistration> {
    // An unreadable registration is like none: it cannot show that a window is there.
    editors
        .names()
        .unwrap_or_default()
        .iter()
        .filter(|name| name.ends_with(".json"))
        .filter_map(|name| editors.read::<EditorRegistration>(name).ok()?)
        .collect()
}

/// Whether the extension is in the default extension directory of VS Code.
pub(super) fn is_installed() -> bool {
    let Ok(home) = etcetera::home_dir() else {
        return false;
    };
    [".vscode", ".vscode-insiders"].iter().any(|profile| {
        std::fs::read_dir(home.join(profile).join("extensions")).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.strip_prefix(EXTENSION))
                    .is_some_and(|rest| rest.starts_with('-'))
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::store::Store;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, Store) {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_at(temp.path(), &["atc", "debugger"]).unwrap();
        (temp, store)
    }

    fn register(store: &Store, instance: &str, pid: i32, protocol: u32, folders: &[&Path]) {
        store
            .editors
            .publish(
                &format!("{instance}.json"),
                &json!({
                    "protocol": protocol, "instance": instance, "version": "0.0.1",
                    "pid": pid, "workspaceFolders": folders,
                }),
            )
            .unwrap();
    }

    #[test]
    fn the_reasons_why_no_window_takes_a_session_are_told_apart() {
        let (_temp, store) = store();
        let root = Path::new("/work 日本語");
        let contest = root.join("abc123");
        let check = |installed| check(&store.editors, &contest, |pid| pid != 9, || installed);

        assert_eq!(check(false), Err(EditorUnavailable::NotInstalled));
        assert_eq!(check(true), Err(EditorUnavailable::NotRunning));
        // Left by a window that was killed.
        register(&store, "dead", 9, PROTOCOL, &[&contest]);
        assert_eq!(check(true), Err(EditorUnavailable::NotRunning));
        // A similar name is not the contest or a parent of it.
        register(
            &store,
            "other",
            1,
            PROTOCOL,
            &[Path::new("/work 日本語/abc")],
        );
        assert!(matches!(
            check(false),
            Err(EditorUnavailable::OtherWorkspace { .. })
        ));
        register(&store, "old", 2, PROTOCOL + 1, &[&contest]);
        assert_eq!(
            check(false),
            Err(EditorUnavailable::Incompatible {
                extension: "0.0.1".into(),
                protocol: PROTOCOL + 1
            })
        );
        register(&store, "parent", 3, PROTOCOL, &[root]);
        assert_eq!(check(false), Ok(()));
    }

    /// On Windows the extension needs atc to register, so a window that seems to be missing may be
    /// one whose VS Code cannot find atc.
    #[test]
    fn a_missing_window_names_the_setting_for_atc_only_where_the_extension_needs_atc() {
        let message = EditorUnavailable::NotRunning.to_string();
        assert!(
            message.contains("no VS Code window is running it"),
            "{message}"
        );
        assert_eq!(
            message.contains("\"atc.executablePath\""),
            cfg!(windows),
            "{message}"
        );
    }

    #[test]
    fn damaged_registrations_are_ignored() {
        let (_temp, store) = store();
        store.editors.create_file("broken.json", b"{").unwrap();
        assert_eq!(
            check(&store.editors, Path::new("/a"), |_| true, || false),
            Err(EditorUnavailable::NotInstalled)
        );
    }
}
