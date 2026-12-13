//! Private directories of the debugger and the files in them.
//!
//! Every directory below the platform's state base is opened one component at a time
//! without following links, belongs to the current user, and gives no access to others.
//! Files appear complete or not at all and never replace an existing name.

use cap_fs_ext::DirExt as _;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use serde::{Serialize, de::DeserializeOwned};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

#[cfg(windows)]
use super::platform::access;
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
            let privacy = if depth == 0 {
                Privacy::Shared
            } else {
                Privacy::Top
            };
            create_private(&dir, name, privacy, true)?;
            let child = dir.open_dir_nofollow(name)?;
            check(&child, &path, privacy)?;
            dir = child;
        }
        Ok(Self { dir, path })
    }

    pub(super) fn ensure_child(&self, name: &str) -> io::Result<Self> {
        create_private(&self.dir, name, Privacy::Inside, true)?;
        self.open_child(name)
    }

    /// Creates `name`. Fails if anything has that name.
    pub(super) fn create_child(&self, name: &str) -> io::Result<Self> {
        create_private(&self.dir, name, Privacy::Inside, false)?;
        self.open_child(name)
    }

    pub(super) fn open_child(&self, name: &str) -> io::Result<Self> {
        let path = self.path.join(name);
        let dir = self.dir.open_dir_nofollow(name)?;
        check(&dir, &path, Privacy::Inside)?;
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
    pub(super) fn remove_child(&self, name: &str) -> io::Result<()> {
        self.remove_child_with(name, &mut retries())
    }

    /// An error on the way, also one that says that something was not found, can be about an
    /// entry that another process removed or added meanwhile, so it alone proves nothing.
    fn remove_child_with(&self, name: &str, retry: &mut Retry<'_>) -> io::Result<()> {
        let mut last = None;
        loop {
            let removed = self.dir.remove_dir_all(name);
            if !self.contains(name)? {
                return Ok(());
            }
            last = removed.err().or(last);
            if !retry(Step::Erase, last.as_ref()) {
                return Err(
                    last.unwrap_or_else(|| io::Error::other("the directory was created again"))
                );
            }
        }
    }

    /// Moves a child directory into `other` in one step. Fails if `other` has that name.
    pub(super) fn move_child(&self, name: &str, other: &Self) -> io::Result<()> {
        safe_file::rename_noclobber_at(&self.dir, &self.file(name), &other.dir, &other.file(name))
    }
}

/// The two steps that remove a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// It leaves `sessions/`, all of it or nothing.
    Leave,
    /// What has left is erased, entry by entry.
    Erase,
}

/// Asked after a step failed, with the error if there was one: whether to try it again. It
/// waits before it says yes, and it has to say no at some time.
///
/// What can stop a removal for a while, and how long that is worth waiting for, differs
/// between systems. What a removal means does not, and no answer changes it:
///
/// - It is done only when nothing has the name any more.
/// - A session that could not leave is still there, complete, and a later sweep tries again.
/// - Neither says anything about processes. Whether they are gone is established before, and a
///   removal that fails does not take that back.
pub(super) type Retry<'a> = dyn FnMut(Step, Option<&io::Error>) -> bool + 'a;

/// On Unix, open files stop neither step. Only entries that others add while the directory is
/// erased do, and that is soon over.
///
/// Windows needs more patience, for both steps. That comes with its debugger.
pub(super) fn retries() -> impl FnMut(Step, Option<&io::Error>) -> bool {
    const ATTEMPTS: usize = 5;

    let mut failed = 0;
    move |step, _| {
        if step == Step::Leave {
            return false;
        }
        failed += 1;
        std::thread::sleep(std::time::Duration::from_millis(5));
        failed < ATTEMPTS
    }
}

/// How private a directory has to be. On Unix, each one shows it by itself. On Windows, the access
/// to a directory comes from the one that contains it, unless it has a list of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Privacy {
    /// `atc`, which also holds files of other features. Others may read it, but it is no link.
    Shared,
    /// The directory of the debugger in it. What others may do there does not continue here.
    Top,
    /// Everything below.
    Inside,
}

/// Creates `name`. With `allow_existing`, whatever has that name already is left as it is; whoever
/// opens it has to [`check`] it.
fn create_private(
    parent: &Dir,
    name: &str,
    privacy: Privacy,
    allow_existing: bool,
) -> io::Result<()> {
    match create_directory(parent, name, privacy) {
        Err(error) if allow_existing && error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

#[cfg(unix)]
fn create_directory(parent: &Dir, name: &str, _: Privacy) -> io::Result<()> {
    use cap_std::fs::{DirBuilder, DirBuilderExt as _};

    let mut builder = DirBuilder::new();
    builder.mode(0o700);
    parent.create_dir_with(name, &builder)
}

#[cfg(windows)]
fn create_directory(parent: &Dir, name: &str, privacy: Privacy) -> io::Result<()> {
    access::create(parent, name, privacy)
}

#[cfg(unix)]
fn check(dir: &Dir, path: &Path, privacy: Privacy) -> io::Result<()> {
    use cap_std::fs::MetadataExt as _;

    let metadata = dir.dir_metadata()?;
    // SAFETY: geteuid has no preconditions.
    let owned = metadata.uid() == unsafe { libc::geteuid() };
    let forbidden = if privacy == Privacy::Shared {
        0o022
    } else {
        0o077
    };
    if owned && metadata.mode() & forbidden == 0 {
        return Ok(());
    }
    Err(not_private(path))
}

#[cfg(windows)]
fn check(dir: &Dir, path: &Path, privacy: Privacy) -> io::Result<()> {
    match access::objection(dir, privacy)? {
        None => Ok(()),
        Some(reason) => {
            let error = not_private(path);
            Err(io::Error::new(error.kind(), format!("{error}: {reason}")))
        }
    }
}

/// An existing directory is never repaired: others may have used it already.
fn not_private(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "debugger state directory must belong to you and be closed to other users: {}",
            path.display()
        ),
    )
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

    /// Puts a new session under its name, complete, with its lock files but not locked. The
    /// caller holds the store lock until it has locked the session.
    ///
    /// Everything that is open in the directory is closed before it moves: Windows does not
    /// move it otherwise. Until the caller releases the store lock, only it knows the session.
    /// Whoever looks through `sessions/` holds that lock, and the ID is not published yet.
    ///
    /// An interruption leaves the session in `partial/`, or here without a holder and without
    /// an adapter. The next sweep removes both: such a session never started anything.
    pub(super) fn publish_session<T: Serialize>(
        &self,
        session: &Token,
        record_name: &str,
        record: &T,
    ) -> io::Result<()> {
        let directory = SessionDir::create(&self.partial, session)?;
        for lock in [SessionDir::OWNER_LOCK, SessionDir::FILES_LOCK] {
            directory.root.create_file(lock, b"")?;
        }
        directory.root.publish(record_name, record)?;
        drop(directory);
        self.partial.move_child(session.as_str(), &self.sessions)
    }

    /// Removes a session. After the first step, no other process finds it any more; what an
    /// interruption leaves after that is removed by [`Self::clear_partial`].
    pub(super) fn discard(&self, session: &str) -> io::Result<()> {
        self.discard_with(session, &mut retries())
    }

    fn discard_with(&self, session: &str, retry: &mut Retry<'_>) -> io::Result<()> {
        while self.sessions.contains(session)? {
            match self.sessions.move_child(session, &self.partial) {
                Ok(()) => break,
                Err(error) if retry(Step::Leave, Some(&error)) => {}
                Err(error) => return Err(error),
            }
        }
        self.partial.remove_child_with(session, retry)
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

    fn is_complete(store: &Store, session: &Token) -> bool {
        let Ok(directory) = SessionDir::open(&store.sessions, session) else {
            return false;
        };
        [
            SessionDir::OWNER_LOCK,
            SessionDir::FILES_LOCK,
            "session.json",
        ]
        .iter()
        .all(|name| directory.root.contains(name).unwrap())
    }

    #[test]
    fn a_session_is_published_complete_and_never_over_another_one() {
        let (_temp, store) = store();
        let session = Token::random().unwrap();
        store
            .publish_session(&session, "session.json", &value("first"))
            .unwrap();
        assert!(is_complete(&store, &session));
        assert!(store.partial.names().unwrap().is_empty());
        let directory = SessionDir::open(&store.sessions, &session).unwrap();
        assert_eq!(
            directory.root.read::<Value>("session.json").unwrap(),
            Some(value("first"))
        );
        drop(directory);

        // The same name again: the session that has it stays as it is, and what was made for the
        // other one is left where every sweep removes it.
        let error = store
            .publish_session(&session, "session.json", &value("second"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        let directory = SessionDir::open(&store.sessions, &session).unwrap();
        assert_eq!(
            directory.root.read::<Value>("session.json").unwrap(),
            Some(value("first"))
        );
        drop(directory);
        assert!(store.clear_partial().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
        assert_eq!(store.sessions.names().unwrap(), [session.to_string()]);

        // A creation that was interrupted before: nothing appears under its name.
        let other = Token::random().unwrap();
        store.partial.create_child(other.as_str()).unwrap();
        assert!(
            store
                .publish_session(&other, "session.json", &value("x"))
                .is_err()
        );
        assert!(!store.sessions.contains(other.as_str()).unwrap());
    }

    /// Whether a removal waits for a session that cannot leave is up to the system. What it
    /// leaves when it gives up is not.
    #[test]
    fn a_session_that_cannot_leave_stays_complete_until_a_later_removal() {
        let (_temp, store) = store();
        let session = Token::random().unwrap();
        store
            .publish_session(&session, "session.json", &value("a"))
            .unwrap();
        // Something has its name in `partial/`, so it cannot move there.
        store.partial.create_child(session.as_str()).unwrap();
        assert!(store.discard(session.as_str()).is_err());
        assert!(is_complete(&store, &session));

        let mut asked = Vec::new();
        let mut retry = |step, error: Option<&io::Error>| {
            asked.push((step, error.is_some()));
            store.partial.remove_child(session.as_str()).unwrap();
            true
        };
        store.discard_with(session.as_str(), &mut retry).unwrap();
        assert_eq!(asked, [(Step::Leave, true)]);
        assert!(store.sessions.names().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
    }

    /// What Unix has done before there were other systems: no patience for leaving, a little
    /// for erasing.
    #[test]
    fn the_retries_of_unix_are_those_of_before() {
        let mut retry = retries();
        assert!(!retry(Step::Leave, None));
        for _ in 0..4 {
            assert!(retry(Step::Erase, None));
        }
        assert!(!retry(Step::Erase, None));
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

    #[cfg(windows)]
    mod windows {
        use super::*;
        use crate::debugger::platform::FileLock;
        use crate::debugger::platform::access::accounts_with_access;
        use crate::safe_file::windows_acl_test_support::{
            self as acl, Trustee, allow, deny, inheritable,
        };
        use std::time::Duration;
        use windows_sys::Win32::Security::{SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED};
        use windows_sys::Win32::Storage::FileSystem::{FILE_ALL_ACCESS, FILE_GENERIC_READ};

        /// A state base like the one of Windows can be: everything made in it is open to others.
        fn open_base() -> tempfile::TempDir {
            let temp = tempfile::tempdir().unwrap();
            let aces = [
                inheritable(allow(Trustee::CurrentUser, FILE_ALL_ACCESS)),
                inheritable(allow(Trustee::Users, FILE_GENERIC_READ)),
                inheritable(allow(Trustee::Everyone, FILE_ALL_ACCESS)),
            ];
            acl::set_dacl(
                temp.path(),
                &aces,
                SE_DACL_PROTECTED | SE_DACL_AUTO_INHERITED,
            );
            temp
        }

        fn open(temp: &tempfile::TempDir) -> io::Result<Store> {
            Store::open_at(temp.path(), &["atc", "debugger"])
        }

        fn tree(directory: &Path, found: &mut Vec<PathBuf>) {
            found.push(directory.to_path_buf());
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    tree(&entry.path(), found);
                } else {
                    found.push(entry.path());
                }
            }
        }

        #[test]
        fn the_state_directory_gives_nothing_to_others() {
            let temp = open_base();
            let store = open(&temp).unwrap();
            let session = Token::random().unwrap();
            store
                .publish_session(&session, "session.json", &value("moved here"))
                .unwrap();
            store.requests.publish("a.json", &value("a")).unwrap();
            let directory = SessionDir::open(&store.sessions, &session).unwrap();
            directory.root.create_file("input", b"1\n").unwrap();
            let _lock = FileLock::wait(
                &store.root.file(Store::LOCK),
                Duration::from_secs(5),
                &|| false,
            )
            .unwrap();
            // A program that knows nothing about access lists, like a compiler or an editor.
            fs::create_dir(directory.program.file("debug")).unwrap();
            fs::write(directory.program.file("debug").join("main.exe"), "").unwrap();

            let owner = acl::owner_bytes(store.root.path());
            let mut user_and_system = accounts_with_access(store.root.path());
            assert_eq!(user_and_system.len(), 3, "{user_and_system:?}");
            user_and_system.retain(|name| name != "S-1-5-18" && name != "S-1-5-32-544");
            assert_eq!(user_and_system.len(), 1, "{user_and_system:?}");

            let mut found = Vec::new();
            tree(store.root.path(), &mut found);
            for expected in [
                "session.json",
                "owner.lock",
                "store.lock",
                "a.json",
                "main.exe",
            ] {
                assert!(
                    found.iter().any(|path| path.ends_with(expected)),
                    "{expected}"
                );
            }
            for path in &found {
                assert_eq!(
                    accounts_with_access(path),
                    accounts_with_access(store.root.path()),
                    "{}",
                    path.display()
                );
            }
            assert_eq!(acl::owner_bytes(store.sessions.path()), owner);
            // `atc` is not the debugger's alone, and is left as others made it.
            let shared = accounts_with_access(&temp.path().join("atc"));
            assert!(shared.contains(&"S-1-1-0".to_owned()), "{shared:?}");
            drop(directory);

            // Everything is accepted again, also after a session has left.
            let again = store.reopen().unwrap();
            SessionDir::open(&again.sessions, &session).unwrap();
            again.discard(session.as_str()).unwrap();
            assert!(again.sessions.names().unwrap().is_empty());
        }

        /// Not even its access is repaired: whoever had it may have left something there.
        #[test]
        fn an_existing_directory_that_others_can_use_is_refused_and_left_as_it_is() {
            let private = || {
                vec![
                    inheritable(allow(Trustee::CurrentUser, FILE_ALL_ACCESS)),
                    inheritable(allow(Trustee::System, FILE_ALL_ACCESS)),
                ]
            };
            let with = |ace| {
                let mut aces = private();
                aces.push(ace);
                aces
            };
            let cases = [
                (
                    with(allow(Trustee::Users, FILE_GENERIC_READ)),
                    "S-1-5-32-545",
                ),
                (
                    with(inheritable(allow(Trustee::Everyone, FILE_ALL_ACCESS))),
                    "S-1-1-0",
                ),
                (
                    with(deny(Trustee::Users, FILE_GENERIC_READ)),
                    "an entry that atc does not use",
                ),
                (
                    vec![allow(Trustee::CurrentUser, FILE_ALL_ACCESS)],
                    "full access to everything in it",
                ),
            ];
            let refused = |temp: &tempfile::TempDir, path: &Path, reason: &str| {
                let mut before = Vec::new();
                tree(temp.path(), &mut before);
                let security = || (acl::owner_bytes(path), acl::dacl_bytes(path));
                let kept = security();
                let error = open(temp).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
                let message = error.to_string();
                assert!(message.contains(reason), "{reason}: {message}");
                assert!(message.contains(&path.display().to_string()), "{message}");
                assert!(security() == kept, "{message}");
                let mut after = Vec::new();
                tree(temp.path(), &mut after);
                assert_eq!(after, before);
            };

            // As another program would have made it, or an atc that did not know better. Whose it
            // is depends on the process: for an elevated one, the system chooses the
            // administrators, and then the owner is the first thing that is wrong.
            let temp = open_base();
            let debugger = temp.path().join("atc").join("debugger");
            fs::create_dir_all(&debugger).unwrap();
            refused(&temp, &debugger, "must belong to you");
            fs::remove_dir(&debugger).unwrap();

            // From here on it belongs to the user, so that only its access list is wrong.
            let atc = Dir::open_ambient_dir(temp.path().join("atc"), ambient_authority()).unwrap();
            access::create(&atc, "debugger", Privacy::Inside).unwrap();
            drop(atc);
            refused(&temp, &debugger, "takes over the access");
            for (aces, reason) in &cases {
                acl::set_dacl(&debugger, aces, SE_DACL_PROTECTED);
                refused(&temp, &debugger, reason);
            }
            // Nothing is wrong with the entries, but a later change of `atc` would add others.
            acl::set_dacl(&debugger, &private(), 0);
            refused(&temp, &debugger, "takes over the access");
            acl::set_dacl(&debugger, &private(), SE_DACL_PROTECTED);
            drop(open(&temp).unwrap());

            // The same further down. The top directory does not vouch for what is in it.
            for name in ["requests", "sessions", "partial", "editors"] {
                let temp = open_base();
                drop(open(&temp).unwrap());
                let path = temp.path().join("atc").join("debugger").join(name);
                for (aces, reason) in &cases {
                    acl::set_dacl(&path, aces, 0);
                    refused(&temp, &path, reason);
                }
            }
        }

        #[test]
        fn a_link_in_place_of_a_directory_is_not_followed() {
            let link = |link: &Path, target: &Path| {
                let made = std::process::Command::new("cmd")
                    .args(["/c", "mklink", "/J"])
                    .args([link, target])
                    .output()
                    .unwrap();
                assert!(made.status.success());
            };
            for name in ["atc", r"atc\debugger", r"atc\debugger\sessions"] {
                let temp = open_base();
                drop(open(&temp).unwrap());
                // It names a directory that would be accepted.
                let place = temp.path().join(name);
                let outside = temp.path().join("outside");
                fs::rename(&place, &outside).unwrap();
                link(&place, &outside);
                let mut before = Vec::new();
                tree(&outside, &mut before);
                assert!(open(&temp).is_err(), "{name}");
                let mut after = Vec::new();
                tree(&outside, &mut after);
                assert_eq!(after, before, "{name}");
                fs::remove_dir(&place).unwrap();
                fs::rename(&outside, &place).unwrap();
                drop(open(&temp).unwrap());
            }

            let temp = open_base();
            let store = open(&temp).unwrap();
            let session = Token::random().unwrap();
            drop(SessionDir::create(&store.sessions, &session).unwrap());
            let outside = temp.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("secret.json"), "{\"text\":\"outside\"}").unwrap();
            link(
                &store.sessions.file(session.as_str()).join("linked"),
                &outside,
            );
            let directory = store.sessions.open_child(session.as_str()).unwrap();
            assert!(directory.open_child("linked").is_err());
            assert!(directory.create_child("linked").is_err());
            assert!(directory.ensure_child("linked").is_err());
            drop(directory);
            // Removing a session removes a link in it, not what the link names.
            store.discard(session.as_str()).unwrap();
            assert!(outside.join("secret.json").is_file());

            // The base itself belongs to the system, which may have moved it elsewhere.
            let moved = temp.path().join("moved");
            link(&moved, temp.path());
            drop(Store::open_at(&moved, &["atc", "debugger"]).unwrap());
            fs::remove_dir(&moved).unwrap();
        }

        /// Sets or deletes a reparse point of a kind that is no link, as cloud storage and others
        /// use them. The system leaves it to a driver what the directory contains.
        fn reparse(directory: &Path, is_set: bool) {
            use std::os::windows::fs::OpenOptionsExt as _;
            use std::os::windows::io::AsRawHandle as _;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            };
            use windows_sys::Win32::System::IO::DeviceIoControl;

            const SET: u32 = 0x0009_00A4;
            const DELETE: u32 = 0x0009_00AC;
            /// Neither of Microsoft nor a substitute for another name.
            const TAG: u32 = 0x0000_0A7C;

            let file = fs::OpenOptions::new()
                .write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(directory)
                .unwrap();
            // The tag, no data, and the GUID of whoever made it.
            let buffer = [TAG, 0, 0x6174_6300, 1, 2, 3];
            let mut returned = 0;
            // SAFETY: an open handle and a complete REPARSE_GUID_DATA_BUFFER.
            let result = unsafe {
                DeviceIoControl(
                    file.as_raw_handle(),
                    if is_set { SET } else { DELETE },
                    buffer.as_ptr().cast(),
                    size_of_val(&buffer) as u32,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(result, 0, "{}", io::Error::last_os_error());
        }

        #[test]
        fn a_directory_that_a_driver_provides_is_refused_like_a_link() {
            for name in ["atc", r"atc\debugger", r"atc\debugger\sessions"] {
                let temp = open_base();
                drop(open(&temp).unwrap());
                let place = temp.path().join(name);
                // Only an empty directory can get one.
                for entry in fs::read_dir(&place).unwrap() {
                    fs::remove_dir_all(entry.unwrap().path()).unwrap();
                }
                reparse(&place, true);
                let error = open(&temp).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
                assert!(
                    error.to_string().ends_with("it is a link"),
                    "{name}: {error}"
                );
                reparse(&place, false);
                assert_eq!(fs::read_dir(&place).unwrap().count(), 0);
                drop(open(&temp).unwrap());
            }
        }

        #[test]
        fn of_first_starts_at_the_same_time_each_finds_a_private_directory() {
            for _ in 0..10 {
                let temp = open_base();
                let together = std::sync::Barrier::new(6);
                std::thread::scope(|scope| {
                    for _ in 0..6 {
                        scope.spawn(|| {
                            together.wait();
                            open(&temp).unwrap();
                        });
                    }
                });
            }
        }
    }
}
