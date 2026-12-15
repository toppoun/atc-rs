//! The paths that atc gives to tools on Windows (DBG1_WINDOWS_SPEC.md 7.1).
//!
//! atc compares and checks paths in the form that `fs::canonicalize` gives (`\\?\C:\…`). The
//! compiler, GDB, the debug information, and the editor take another one: g++ fails with that
//! prefix, and GDB cannot use paths outside ASCII. This is the one place that makes the form for
//! tools, and it makes one only for a path that every one of them reads the same way:
//!
//! - a path on a drive letter (`\\?\C:\…`); UNC paths and every other form have not been tried,
//! - only ASCII, and at most [`LONGEST`] characters,
//! - the same path again when the system makes the path without the prefix canonical once more.
//!
//! Otherwise it says why ([`Unfit`]), and nothing may be made for a tool with that path. Paths that
//! do not exist yet are checked with their existing parent ([`with_name`]). Test, Watch, Stress, and
//! submission never use this.

use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

/// The longest path that a tool is given: `MAX_PATH` without its final zero.
pub(in crate::debugger) const LONGEST: usize = 259;

/// Why a path is not given to a tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::debugger) enum Unfit {
    /// It is not on a drive letter: a UNC path, a device, or not canonical.
    NotOnADrive,
    /// It has characters outside ASCII.
    NotAscii,
    TooLong {
        length: usize,
    },
    /// Without the prefix, the system reads it as another path: for example one that ends with a
    /// dot or a space, or one with the name of a device.
    ReadOtherwise,
}

impl fmt::Display for Unfit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOnADrive => f.write_str(
                "it is not on a drive letter (a network or UNC path, for example), which the \
                 debugger does not support",
            ),
            Self::NotAscii => {
                f.write_str("it contains characters outside ASCII, which GDB on Windows cannot use")
            }
            Self::TooLong { length } => write!(
                f,
                "it is {length} characters long, and the debugger supports at most {LONGEST}"
            ),
            Self::ReadOtherwise => f.write_str(
                "Windows reads it as another path without its `\\\\?\\` prefix (a name that ends \
                 with a dot or a space, or the name of a device)",
            ),
        }
    }
}

/// `canonical`, a path that `fs::canonicalize` gave, in the form for tools. A path whose form for
/// tools the system cannot make canonical again does not fit either: it is not known to be the same.
pub(in crate::debugger) fn tool_path(canonical: &Path) -> Result<PathBuf, Unfit> {
    let stripped = strip(canonical).ok_or(Unfit::NotOnADrive)?;
    fits(&stripped)?;
    match std::fs::canonicalize(&stripped) {
        Ok(again) if again == canonical => Ok(PathBuf::from(stripped)),
        _ => Err(Unfit::ReadOtherwise),
    }
}

/// An existing `path` in the form for tools. An error says that it could not be made canonical;
/// [`Unfit`] that it was, and does not fit.
pub(in crate::debugger) fn of_existing(path: &Path) -> io::Result<Result<PathBuf, Unfit>> {
    Ok(tool_path(&std::fs::canonicalize(path)?))
}

/// `path` as the user knows it: without the prefix of a canonical path.
pub(in crate::debugger) fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    text.strip_prefix(r"\\?\")
        .map_or(text.clone(), str::to_owned)
}

/// The path that `name` will have in `parent`, which is already in the form for tools, before it
/// exists. `name` may have several components; each is a plain name.
pub(in crate::debugger) fn with_name(parent: &Path, name: &str) -> Result<PathBuf, Unfit> {
    let plain = name.split('\\').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.ends_with(['.', ' '])
            && !part.contains(['/', ':', '"', '<', '>', '|', '?', '*'])
    });
    if !plain {
        return Err(Unfit::ReadOtherwise);
    }
    let path = parent.join(name);
    fits(path.to_str().ok_or(Unfit::NotAscii)?)?;
    Ok(path)
}

/// `\\?\C:\…` without its prefix, if it has that form.
fn strip(canonical: &Path) -> Option<String> {
    match canonical.components().next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) => {}
        _ => return None,
    }
    let text = canonical.to_str()?;
    let stripped = text.strip_prefix(r"\\?\")?;
    // The drive, its root, and nothing else that the prefix kept from being read.
    let bytes = stripped.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\")
        .then(|| stripped.to_owned())
}

fn fits(path: &str) -> Result<(), Unfit> {
    if !path.is_ascii() {
        return Err(Unfit::NotAscii);
    }
    // ASCII: one character is one unit, as the system counts them.
    if path.len() > LONGEST {
        return Err(Unfit::TooLong { length: path.len() });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap()
    }

    #[test]
    fn a_plain_directory_on_a_drive_loses_only_its_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("abc 123");
        std::fs::create_dir(&directory).unwrap();
        let canonical = canonical(&directory);
        let tool = tool_path(&canonical).unwrap();
        assert_eq!(
            tool.to_str().unwrap(),
            canonical.to_str().unwrap().strip_prefix(r"\\?\").unwrap()
        );
        // The tool form names the same directory.
        assert_eq!(std::fs::canonicalize(&tool).unwrap(), canonical);
        assert_eq!(of_existing(&directory).unwrap().unwrap(), tool);
    }

    #[test]
    fn non_ascii_unc_and_other_forms_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let japanese = temp.path().join("日本語");
        std::fs::create_dir(&japanese).unwrap();
        assert_eq!(of_existing(&japanese).unwrap(), Err(Unfit::NotAscii));
        for path in [
            r"\\?\UNC\server\share\contest",
            r"\\server\share\contest",
            r"\\.\C:\contest",
            r"C:\contest",
            r"contest",
        ] {
            assert_eq!(
                tool_path(Path::new(path)),
                Err(Unfit::NotOnADrive),
                "{path}"
            );
        }
        // A share on this machine is canonical as UNC.
        let drive = canonical(temp.path()).to_str().unwrap()[4..5].to_owned();
        let share = format!(
            r"\\localhost\{drive}$\{}",
            &temp.path().to_str().unwrap()[3..]
        );
        if let Ok(canonical) = std::fs::canonicalize(&share) {
            assert_eq!(tool_path(&canonical), Err(Unfit::NotOnADrive));
        }
    }

    #[test]
    fn a_path_that_is_read_otherwise_without_its_prefix_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let base = canonical(temp.path());
        // Only the verbatim form can make these names.
        for name in ["trailing.", "trailing ", "nul"] {
            let verbatim = base.join(name);
            std::fs::create_dir(&verbatim).unwrap();
            let canonical = canonical(&verbatim);
            assert_eq!(tool_path(&canonical), Err(Unfit::ReadOtherwise), "{name:?}");
            std::fs::remove_dir(&verbatim).unwrap();
        }
    }

    #[test]
    fn paths_longer_than_a_tool_takes_are_refused_and_the_limit_is_kept() {
        let temp = tempfile::tempdir().unwrap();
        let parent = of_existing(temp.path()).unwrap().unwrap();
        let room = LONGEST - parent.to_str().unwrap().len() - 1;
        let fitting = "a".repeat(room);
        assert_eq!(
            with_name(&parent, &fitting)
                .unwrap()
                .to_str()
                .unwrap()
                .len(),
            LONGEST
        );
        let long = "a".repeat(room + 1);
        assert_eq!(
            with_name(&parent, &long),
            Err(Unfit::TooLong {
                length: LONGEST + 1
            })
        );
        // The verbatim form can make such a directory; its tool form is refused.
        let made = canonical(temp.path()).join(&long);
        std::fs::create_dir(&made).unwrap();
        assert_eq!(
            tool_path(&canonical(&made)),
            Err(Unfit::TooLong {
                length: LONGEST + 1
            })
        );
    }

    #[test]
    fn a_name_to_be_made_is_plain_and_ascii() {
        let parent = Path::new(r"C:\a");
        assert_eq!(
            with_name(parent, r"program\main.exe").unwrap(),
            Path::new(r"C:\a\program\main.exe")
        );
        for name in ["", r"..\b", "b.", "b ", r"b\\c", "b:c", "b/c", "日本"] {
            assert!(with_name(parent, name).is_err(), "{name:?}");
        }
    }
}
