//! Private directories of the debugger and the files in them.
//!
//! Every directory below the platform's state base is opened one component at a time
//! without following links, belongs to the current user, and gives no access to others.
//! Files appear complete or not at all and never replace an existing name.

use cap_fs_ext::DirExt as _;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, DirBuilder, OpenOptions};
use serde::{Serialize, de::DeserializeOwned};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use super::types::Token;
use crate::safe_file;

/// Longest protocol file that is read.
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// An open directory that only the current user can use.
#[derive(Debug)]
pub(super) struct PrivateDir {
    dir: Dir,
    path: PathBuf,
}

impl PrivateDir {
    /// Opens `path` below the state base, creating missing private components.
    /// `state_base` itself belongs to the platform and may be a link.
    pub(super) fn ensure(state_base: &Path, components: &[&str]) -> io::Result<Self> {
        fs::create_dir_all(state_base)?;
        let mut dir = Dir::open_ambient_dir(state_base, ambient_authority())?;
        let mut path = state_base.to_path_buf();
        for (depth, name) in components.iter().enumerate() {
            path.push(name);
            create_private(&dir, name, true)?;
            let child = dir.open_dir_nofollow(name)?;
            // `atc` also holds files of other features; only its type and owner matter here.
            check(&child, &path, depth > 0)?;
            dir = child;
        }
        Ok(Self { dir, path })
    }

    pub(super) fn ensure_child(&self, name: &str) -> io::Result<Self> {
        create_private(&self.dir, name, true)?;
        self.open_child(name)
    }

    /// Creates `name`. Fails if anything has that name.
    pub(super) fn create_child(&self, name: &str) -> io::Result<Self> {
        create_private(&self.dir, name, false)?;
        self.open_child(name)
    }

    pub(super) fn open_child(&self, name: &str) -> io::Result<Self> {
        let path = self.path.join(name);
        let dir = self.dir.open_dir_nofollow(name)?;
        check(&dir, &path, true)?;
        Ok(Self { dir, path })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Whether an entry of any type has this name.
    pub(super) fn contains(&self, name: &str) -> io::Result<bool> {
        match self.dir.symlink_metadata(name) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Names of the entries that are valid UTF-8, in order.
    pub(super) fn names(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in self.dir.entries()? {
            if let Ok(name) = entry?.file_name().into_string() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Creates a private file with exactly `contents`. Fails if the name exists.
    pub(super) fn create_file(&self, name: &str, contents: &[u8]) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        self.dir.open_with(name, &options)?.write_all(contents)
    }

    /// Publishes `value` under `name`: complete, and only if the name is unused.
    pub(super) fn publish<T: Serialize>(&self, name: &str, value: &T) -> io::Result<()> {
        let contents = serde_json::to_vec(value).map_err(io::Error::other)?;
        let temporary = format!(".{}.tmp", Token::random()?);
        let published = self.create_file(&temporary, &contents).and_then(|()| {
            safe_file::rename_noclobber_at(
                &self.dir,
                &self.path.join(&temporary),
                &self.dir,
                &self.path.join(name),
            )
        });
        if published.is_err() {
            let _ = self.dir.remove_file(&temporary);
        }
        published
    }

    /// Reads a published file. `None` when there is none yet.
    pub(super) fn read<T: DeserializeOwned>(&self, name: &str) -> io::Result<Option<T>> {
        let path = self.path.join(name);
        let snapshot = match safe_file::read_bounded_regular_file_snapshot_at(
            &self.dir,
            OsStr::new(name),
            &path,
            MAX_FILE_BYTES,
        ) {
            Ok(snapshot) => snapshot,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        serde_json::from_slice(&snapshot.bytes)
            .map(Some)
            .map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid file {}: {error}", path.display()),
                )
            })
    }

    /// Removes a file. A missing file is not an error.
    pub(super) fn remove_file(&self, name: &str) -> io::Result<()> {
        match self.dir.remove_file(name) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Removes a child directory and everything in it, without following links. Succeeds
    /// only when nothing has this name afterwards.
    ///
    /// An error on the way, also one that says that something was not found, can be about an
    /// entry that another process removed or added meanwhile, so it alone proves nothing.
    pub(super) fn remove_child(&self, name: &str) -> io::Result<()> {
        const ATTEMPTS: usize = 5;

        let mut last = None;
        for _ in 0..ATTEMPTS {
            let removed = self.dir.remove_dir_all(name);
            if !self.contains(name)? {
                return Ok(());
            }
            last = removed.err().or(last);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err(last.unwrap_or_else(|| io::Error::other("the directory was created again")))
    }

    /// Moves a child directory into `other` in one step. Fails if `other` has that name.
    pub(super) fn move_child(&self, name: &str, other: &Self) -> io::Result<()> {
        safe_file::rename_noclobber_at(&self.dir, &self.file(name), &other.dir, &other.file(name))
    }
}

fn create_private(parent: &Dir, name: &str, allow_existing: bool) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use cap_std::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    match parent.create_dir_with(name, &builder) {
        Err(error) if allow_existing && error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

#[cfg(unix)]
fn check(dir: &Dir, path: &Path, private: bool) -> io::Result<()> {
    use cap_std::fs::MetadataExt as _;

    let metadata = dir.dir_metadata()?;
    // SAFETY: geteuid has no preconditions.
    let owned = metadata.uid() == unsafe { libc::geteuid() };
    let forbidden = if private { 0o077 } else { 0o022 };
    if owned && metadata.mode() & forbidden == 0 {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "debugger state directory must belong to you and be closed to other users: {}",
            path.display()
        ),
    ))
}

/// Access control of the Windows state directory is decided with the Windows debugger.
#[cfg(not(unix))]
fn check(_dir: &Dir, _path: &Path, _private: bool) -> io::Result<()> {
    Ok(())
}

/// The state directory of the debugger.
#[derive(Debug)]
pub(super) struct Store {
    /// What [`Self::open_at`] was called with.
    location: (PathBuf, &'static [&'static str]),
    pub(super) root: PrivateDir,
    /// `<session>.json`: requests that wait for an editor window.
    pub(super) requests: PrivateDir,
    /// Complete sessions. A session gets here and leaves in one step.
    pub(super) sessions: PrivateDir,
    /// Sessions that are being created or removed. Nothing in here is in use, so whoever
    /// holds the store lock may remove all of it.
    pub(super) partial: PrivateDir,
    /// `<instance>.json`: running editor extensions.
    pub(super) editors: PrivateDir,
}

impl Store {
    pub(super) const LOCK: &str = "store.lock";

    pub(super) fn open() -> io::Result<Self> {
        let (base, components) =
            crate::paths::debugger_state_location().map_err(io::Error::other)?;
        Self::open_at(&base, components)
    }

    pub(super) fn open_at(base: &Path, components: &'static [&'static str]) -> io::Result<Self> {
        let root = PrivateDir::ensure(base, components)?;
        Ok(Self {
            location: (base.to_path_buf(), components),
            requests: root.ensure_child("requests")?,
            sessions: root.ensure_child("sessions")?,
            partial: root.ensure_child("partial")?,
            editors: root.ensure_child("editors")?,
            root,
        })
    }

    /// Opens the same place again. It is created again if it was removed meanwhile.
    pub(super) fn reopen(&self) -> io::Result<Self> {
        let (base, components) = &self.location;
        Self::open_at(base, components)
    }

    /// Removes a session. After the first step, no other process finds it any more; what an
    /// interruption leaves after that is removed by [`Self::clear_partial`].
    pub(super) fn discard(&self, session: &str) -> io::Result<()> {
        if self.sessions.contains(session)? {
            self.sessions.move_child(session, &self.partial)?;
        }
        self.partial.remove_child(session)
    }

    /// Removes what interrupted creations and removals left. Returns what could not be
    /// removed; it stays for the next time.
    pub(super) fn clear_partial(&self) -> io::Result<Vec<String>> {
        let mut failed = Vec::new();
        for name in self.partial.names()? {
            if let Err(error) = self.partial.remove_child(&name) {
                failed.push(format!("{}: {error}", self.partial.file(&name).display()));
            }
        }
        Ok(failed)
    }
}

/// The directory of one session.
#[derive(Debug)]
pub(super) struct SessionDir {
    pub(super) root: PrivateDir,
    pub(super) replies: PrivateDir,
    pub(super) status: PrivateDir,
    pub(super) adapters: PrivateDir,
    pub(super) generations: PrivateDir,
    pub(super) io: PrivateDir,
    /// Where a language's preparation puts what the adapter launches.
    pub(super) program: PrivateDir,
}

impl SessionDir {
    /// Held as long as the session is wanted. Its release makes the adapter host and the
    /// guards end every process.
    pub(super) const OWNER_LOCK: &str = "owner.lock";
    /// Held by the same process until it needs nothing in this directory any more, which is
    /// later: it still reads what the host reports.
    pub(super) const FILES_LOCK: &str = "files.lock";
    /// Exists while the program is built, and is locked as long as a process of that build
    /// runs, also without the owner.
    pub(super) const BUILD_LOCK: &str = "build.lock";
    pub(super) const INPUT: &str = "input";

    pub(super) fn create(parent: &PrivateDir, session: &Token) -> io::Result<Self> {
        let root = parent.create_child(session.as_str())?;
        for name in ["replies", "status", "adapters", "gen", "io", "program"] {
            root.create_child(name)?;
        }
        Self::from_root(root)
    }

    pub(super) fn open(sessions: &PrivateDir, session: &Token) -> io::Result<Self> {
        Self::from_root(sessions.open_child(session.as_str())?)
    }

    fn from_root(root: PrivateDir) -> io::Result<Self> {
        Ok(Self {
            replies: root.open_child("replies")?,
            status: root.open_child("status")?,
            adapters: root.open_child("adapters")?,
            generations: root.open_child("gen")?,
            io: root.open_child("io")?,
            program: root.open_child("program")?,
            root,
        })
    }

    pub(super) fn owner_lock(&self) -> PathBuf {
        self.root.file(Self::OWNER_LOCK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Value {
        text: String,
    }

    fn value(text: &str) -> Value {
        Value { text: text.into() }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_at(&temp.path().join("状態 state"), &["atc", "debugger"]).unwrap();
        (temp, store)
    }

    #[test]
    fn a_published_file_is_complete_and_never_replaced() {
        let (_temp, store) = store();
        assert_eq!(store.requests.read::<Value>("a.json").unwrap(), None);
        store.requests.publish("a.json", &value("first")).unwrap();
        let error = store
            .requests
            .publish("a.json", &value("second"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            store.requests.read::<Value>("a.json").unwrap(),
            Some(value("first"))
        );
        // The refused publication leaves no temporary file.
        assert_eq!(store.requests.names().unwrap(), ["a.json"]);
        store.requests.remove_file("a.json").unwrap();
        store.requests.remove_file("a.json").unwrap();
    }

    #[test]
    fn partial_and_oversized_files_are_errors() {
        let (_temp, store) = store();
        store
            .requests
            .create_file("part.json", b"{\"text\":")
            .unwrap();
        assert_eq!(
            store
                .requests
                .read::<Value>("part.json")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let large = format!("{{\"text\":\"{}\"}}", "x".repeat(MAX_FILE_BYTES as usize));
        store
            .requests
            .create_file("large.json", large.as_bytes())
            .unwrap();
        assert!(store.requests.read::<Value>("large.json").is_err());
    }

    #[test]
    fn a_session_directory_is_created_once_and_removed_with_its_contents() {
        let (_temp, store) = store();
        let session = Token::random().unwrap();
        let directory = SessionDir::create(&store.sessions, &session).unwrap();
        directory.root.create_file("input", b"1\n").unwrap();
        assert_eq!(
            SessionDir::create(&store.sessions, &session)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        SessionDir::open(&store.sessions, &session).unwrap();
        // Windows does not remove a directory that is still open.
        drop(directory);
        store.sessions.remove_child(session.as_str()).unwrap();
        assert!(!store.sessions.contains(session.as_str()).unwrap());
        store.sessions.remove_child(session.as_str()).unwrap();
    }

    #[test]
    fn an_interrupted_removal_is_finished_later_and_hides_the_session_at_once() {
        let (_temp, store) = store();
        let session = Token::random().unwrap();
        drop(SessionDir::create(&store.sessions, &session).unwrap());
        // As if the process had ended between the two steps, and again within the second.
        store
            .sessions
            .move_child(session.as_str(), &store.partial)
            .unwrap();
        assert!(store.sessions.names().unwrap().is_empty());
        assert!(SessionDir::open(&store.sessions, &session).is_err());
        let rest = store.partial.open_child(session.as_str()).unwrap();
        rest.remove_child("adapters").unwrap();
        drop(rest);
        assert!(store.clear_partial().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());

        // The same through the one call, which can also be repeated.
        drop(SessionDir::create(&store.sessions, &session).unwrap());
        store.discard(session.as_str()).unwrap();
        store.discard(session.as_str()).unwrap();
        assert!(store.sessions.names().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_removal_that_fails_is_not_reported_as_done() {
        use std::os::unix::fs::PermissionsExt as _;

        let (_temp, store) = store();
        let session = Token::random().unwrap();
        let directory = SessionDir::create(&store.sessions, &session).unwrap();
        directory.status.create_file("1.json", b"{}").unwrap();
        let status = store.partial.file(session.as_str()).join("status");
        let mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(directory.status.path(), 0o500);
        assert!(store.discard(session.as_str()).is_err());
        // It is not offered as a session any more, and the rest is still known.
        assert!(store.sessions.names().unwrap().is_empty());
        assert_eq!(store.clear_partial().unwrap().len(), 1);
        mode(&status, 0o700);
        assert!(store.clear_partial().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
    }

    // How Windows moves a directory with open files is decided with the Windows debugger.
    #[cfg(unix)]
    /// Another process removes some of the files at the same time, so that the removal finds
    /// them missing. That is no sign that the rest is gone.
    #[test]
    fn a_removal_that_misses_an_entry_is_not_reported_as_done() {
        let temp = tempfile::tempdir().unwrap();
        let root = PrivateDir::ensure(temp.path(), &["state"]).unwrap();
        for _ in 0..20 {
            let child = root.create_child("child").unwrap();
            let names = (0..200).map(|n| format!("{n}.json")).collect::<Vec<_>>();
            for name in &names {
                child.create_file(name, b"{}").unwrap();
            }
            let path = child.path().to_path_buf();
            let other = std::thread::spawn(move || {
                for name in names.iter().rev() {
                    let _ = fs::remove_file(path.join(name));
                }
            });
            let removed = root.remove_child("child");
            let is_there = root.contains("child").unwrap();
            other.join().unwrap();
            assert_eq!(removed.is_ok(), !is_there, "{removed:?}");
            root.remove_child("child").unwrap();
        }
    }

    // Windows does not rename a directory while a file in it is open, so a writer can stop the
    // removal there. What has to hold instead is decided and tested with the Windows debugger
    // (DBG1-W).
    #[cfg(unix)]
    #[test]
    fn writers_that_still_know_the_old_path_do_not_stop_a_removal() {
        let (_temp, store) = store();
        for _ in 0..30 {
            let session = Token::random().unwrap();
            let directory = SessionDir::create(&store.sessions, &session).unwrap();
            let status = directory.status.path().to_path_buf();
            drop(directory);
            let (writing_tx, writing_rx) = std::sync::mpsc::channel();
            // What the editor extension does when its debug session ends.
            let writer = std::thread::spawn(move || {
                for number in 0.. {
                    let written = fs::write(status.join(format!("{number}.tmp")), b"{}");
                    let _ = writing_tx.send(());
                    if written.is_err() {
                        return;
                    }
                }
            });
            writing_rx.recv().unwrap();
            store.discard(session.as_str()).unwrap();
            assert!(store.partial.names().unwrap().is_empty());
            writer.join().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn directories_and_files_are_private_and_open_ones_are_refused() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777;
        let (temp, store) = store();
        store.requests.publish("a.json", &value("a")).unwrap();
        assert_eq!(mode(store.sessions.path()), 0o700);
        assert_eq!(mode(&store.requests.file("a.json")), 0o600);

        fs::set_permissions(store.sessions.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let reopened = Store::open_at(&temp.path().join("状態 state"), &["atc", "debugger"]);
        assert_eq!(
            reopened.unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );

        // A link is neither followed as a directory nor read as a file.
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.json"), "{\"text\":\"outside\"}").unwrap();
        symlink(&outside, store.root.file("linked")).unwrap();
        assert!(store.root.open_child("linked").is_err());
        symlink(
            outside.join("secret.json"),
            store.requests.file("link.json"),
        )
        .unwrap();
        assert!(store.requests.read::<Value>("link.json").is_err());

        // Removing a session removes a link in it, not what the link names.
        let session = Token::random().unwrap();
        let directory = SessionDir::create(&store.sessions, &session).unwrap();
        symlink(&outside, directory.root.file("linked")).unwrap();
        store.sessions.remove_child(session.as_str()).unwrap();
        assert!(outside.join("secret.json").is_file());
    }
}
