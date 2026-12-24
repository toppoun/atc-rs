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

/// Installs the extension together with the atc of the same checkout, in the root of a copy of the
/// atc-rs repository (`tools/debugger-check/install.py`).
#[cfg(windows)]
pub(crate) const INSTALL: &str = r"python -B tools\debugger-check\install.py";
#[cfg(not(windows))]
pub(crate) const INSTALL: &str = "python3 -B tools/debugger-check/install.py";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EditorUnavailable {
    /// No running extension, and none in VS Code's own extension directory.
    NotInstalled,
    /// Installed, but no VS Code window runs it.
    NotRunning { contest: PathBuf },
    /// Running, but no window shows the contest directory.
    OtherWorkspace { contest: PathBuf },
    /// A window shows the contest directory, but its extension speaks another version.
    Incompatible { extension: String, protocol: u32 },
}

impl fmt::Display for EditorUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => write!(
                formatter,
                "the atc debugger extension for VS Code was not found\n\
                 The debugger needs it; every other atc command works without it.\n\
                 It is not published. In a copy of the atc-rs repository, install it together with \
                 the atc of the same copy:\n  \
                 {INSTALL}\n\
                 Do what it says next (set \"atc.executablePath\" in the VS Code user settings to the \
                 atc that it installed), and run this command again with that atc."
            ),
            Self::NotRunning { contest } => {
                write!(
                    formatter,
                    "the atc debugger extension is installed, but no VS Code window is running it\n\
                     {}",
                    OpenContest(contest)
                )?;
                // There the extension runs atc to find the state of the debugger, and it cannot
                // register without it (DBG1_WINDOWS_SPEC.md 8.1).
                #[cfg(windows)]
                formatter.write_str(concat!(
                    "\nIf VS Code cannot find atc, the extension says so in its output ",
                    "(\"atc Debugger\"): set \"atc.executablePath\" in the VS Code user settings to ",
                    "the absolute path of this atc (after install.py: ",
                    "%LOCALAPPDATA%\\atc-dev\\atc-dev.exe), then run this command again.",
                ))?;
                Ok(())
            }
            Self::OtherWorkspace { contest } => write!(
                formatter,
                "no VS Code window with the atc debugger extension shows this contest\n{}",
                OpenContest(contest)
            ),
            Self::Incompatible {
                extension,
                protocol,
            } => write!(
                formatter,
                "the atc debugger extension {extension} does not match this atc (protocol \
                 {protocol}, expected {PROTOCOL})\n\
                 Install both again from one copy of the atc-rs repository:\n  \
                 {INSTALL}\n\
                 then reload every VS Code window (Developer: Reload Window), and run this command \
                 again with the atc that it installed."
            ),
        }
    }
}

/// How to open the contest in a window that runs the extension. The command line can be pasted as
/// it is, also when the path has spaces or quotes.
struct OpenContest<'a>(&'a Path);

impl fmt::Display for OpenContest<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Open {} (or a folder that contains it) in VS Code, for example in a new window with:\n  \
             code --new-window {}\n\
             The extension does not run in Restricted Mode: trust the folder when VS Code asks. A \
             window that was open while the extension was installed or updated needs Developer: \
             Reload Window. Then run this command again.",
            self.0.display(),
            shell_quoted(&self.0.to_string_lossy())
        )
    }
}

/// `text` as one argument of the usual shell: zsh or bash on macOS.
#[cfg(not(windows))]
fn shell_quoted(text: &str) -> String {
    let plain =
        |character: char| character.is_ascii_alphanumeric() || "_@%+=:,./-".contains(character);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r#"'"'"'"#))
}

/// `text` as one argument of the usual shells on Windows. Double quotes work in both PowerShell
/// and Command Prompt; only PowerShell, the default of Windows Terminal and VS Code, takes a path
/// with `$`, a backquote, or `%` literally, in single quotes. Windows paths have no `"`.
#[cfg(windows)]
fn shell_quoted(text: &str) -> String {
    let plain =
        |character: char| character.is_ascii_alphanumeric() || r"_.:\/-".contains(character);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else if text.contains(['$', '`', '%']) {
        format!("'{}'", text.replace('\'', "''"))
    } else {
        format!("\"{text}\"")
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
            EditorUnavailable::NotRunning {
                contest: contest.to_path_buf(),
            }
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

        let not_running = Err(EditorUnavailable::NotRunning {
            contest: contest.clone(),
        });
        assert_eq!(check(false), Err(EditorUnavailable::NotInstalled));
        assert_eq!(check(true), not_running);
        // Left by a window that was killed.
        register(&store, "dead", 9, PROTOCOL, &[&contest]);
        assert_eq!(check(true), not_running);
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
        let message = EditorUnavailable::NotRunning {
            contest: PathBuf::from("contest"),
        }
        .to_string();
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

    /// The extension is not published: the message names the script that installs it with an atc
    /// of the same checkout (DBG3_DESIGN.md G-2).
    #[test]
    fn a_missing_extension_is_installed_with_the_atc_that_belongs_to_it() {
        let message = EditorUnavailable::NotInstalled.to_string();
        assert!(message.contains(&format!("\n  {INSTALL}\n")), "{message}");
        assert!(message.contains("\"atc.executablePath\""), "{message}");
        assert!(!message.contains("extensionDevelopmentPath"), "{message}");
        let message = EditorUnavailable::Incompatible {
            extension: "0.0.1".into(),
            protocol: 1,
        }
        .to_string();
        assert!(message.contains(&format!("\n  {INSTALL}\n")), "{message}");
        assert!(message.contains("Developer: Reload Window"), "{message}");
    }

    /// The window that is missing is opened with a command that the shell takes as it is
    /// (DBG3_DESIGN.md G-3).
    #[test]
    fn the_contest_is_opened_with_a_command_that_can_be_pasted() {
        let contest = if cfg!(windows) {
            PathBuf::from(r"C:\work space\abc001")
        } else {
            PathBuf::from("/work 日本語/it's $HOME/abc001")
        };
        for unavailable in [
            EditorUnavailable::NotRunning {
                contest: contest.clone(),
            },
            EditorUnavailable::OtherWorkspace {
                contest: contest.clone(),
            },
        ] {
            let message = unavailable.to_string();
            let line = message
                .lines()
                .find_map(|line| line.strip_prefix("  code --new-window "))
                .unwrap_or_else(|| panic!("no command: {message}"));
            assert_eq!(line, shell_quoted(&contest.to_string_lossy()), "{message}");
            assert!(message.contains("Restricted Mode"), "{message}");
            assert!(
                message.contains(&format!("Open {}", contest.display())),
                "{message}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_quoted_path_is_one_argument_of_the_shell() {
        for path in [
            "/plain/abc001",
            "/work 日本語/abc",
            "/it's/a \"b\" $HOME `x` \\ *",
            "",
        ] {
            let quoted = shell_quoted(path);
            let output = std::process::Command::new("/bin/sh")
                .args(["-c", &format!("printf '%s|' {quoted}")])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("{path}|"),
                "{quoted}"
            );
        }
        assert_eq!(shell_quoted("/plain/abc001"), "/plain/abc001");
    }

    #[cfg(windows)]
    #[test]
    fn a_quoted_path_is_one_argument_of_the_shell() {
        assert_eq!(shell_quoted(r"C:\work\abc001"), r"C:\work\abc001");
        assert_eq!(
            shell_quoted(r"C:\work space\abc001"),
            r#""C:\work space\abc001""#
        );
        assert_eq!(shell_quoted(r"C:\it's $x\abc001"), r"'C:\it''s $x\abc001'");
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
