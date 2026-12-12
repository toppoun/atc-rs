//! `flock` locks. The kernel releases them when the last descriptor of the open file
//! closes, so also when the holder is killed. Descriptors are close-on-exec: a compiler or
//! another child never keeps a lock alive, except one made for exactly that.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use super::check;
use crate::attempt::clean_cancellation_io_error;

/// How often a lock that another process holds is looked at again.
const RETRY: Duration = Duration::from_millis(20);

/// The same for the lock of an owner, which is watched as long as the session lasts.
const OWNER_POLL: Duration = Duration::from_millis(50);

/// An exclusive lock held until this value is dropped or the process ends.
#[derive(Debug)]
pub(in crate::debugger) struct FileLock {
    _file: File,
}

impl FileLock {
    /// Creates `path` and locks it. Fails if the path exists.
    pub(in crate::debugger) fn create(path: &Path) -> io::Result<Self> {
        Self::acquire(
            OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)?,
            libc::LOCK_EX | libc::LOCK_NB,
        )
    }

    /// Locks `path`, which exists and which nobody else locks. Does not wait.
    pub(in crate::debugger) fn take(path: &Path) -> io::Result<Self> {
        Self::acquire(
            OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?,
            libc::LOCK_EX | libc::LOCK_NB,
        )
    }

    /// Like [`create`](Self::create), but every program that this process starts while it
    /// holds the lock holds it too. It is released when the last of them has ended.
    pub(in crate::debugger) fn create_for_children(path: &Path) -> io::Result<Self> {
        let lock = Self::create(path)?;
        // SAFETY: plain system call on an open descriptor.
        check(unsafe { libc::fcntl(lock._file.as_raw_fd(), libc::F_SETFD, 0) })?;
        Ok(lock)
    }

    /// Opens or creates `path` and waits for the lock, at most for `limit` (an error of the
    /// kind `TimedOut`) and only until `is_cancelled`.
    pub(in crate::debugger) fn wait(
        path: &Path,
        limit: Duration,
        is_cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let deadline = Instant::now() + limit;
        loop {
            if is_cancelled() {
                return Err(clean_cancellation_io_error());
            }
            match flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
                Ok(()) => return Ok(Self { _file: file }),
                Err(error) if error.kind() != io::ErrorKind::WouldBlock => return Err(error),
                Err(_) if Instant::now() >= deadline => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("another process holds the lock {}", path.display()),
                    ));
                }
                Err(_) => std::thread::sleep(RETRY),
            }
        }
    }

    fn acquire(file: File, operation: libc::c_int) -> io::Result<Self> {
        flock(&file, operation)?;
        Ok(Self { _file: file })
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

fn flock(file: &File, operation: libc::c_int) -> io::Result<()> {
    loop {
        // SAFETY: the descriptor is open for the duration of the call.
        match check(unsafe { libc::flock(file.as_raw_fd(), operation) }) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => return result.map(|_| ()),
        }
    }
}

/// Whether another open file holds the exclusive lock of `path`. A free lock says only that
/// the holder is gone, not what it left behind.
pub(in crate::debugger) fn is_locked(path: &Path) -> io::Result<bool> {
    match flock(&open(path)?, libc::LOCK_SH | libc::LOCK_NB) {
        Ok(()) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(true),
        Err(error) => Err(error),
    }
}

/// Opens `path` for [`wait_until_released`].
pub(super) fn open_for_wait(path: &Path) -> io::Result<File> {
    open(path)
}

/// Returns once nobody holds the exclusive lock of `file`.
///
/// This does not block in `flock`: macOS wakes only the first process that waits for a lock
/// and lets the others wait for that one, so a halted adapter host would keep the guards
/// from noticing that the owner is gone.
pub(super) fn wait_until_released(file: &File) -> io::Result<()> {
    loop {
        match flock(file, libc::LOCK_SH | libc::LOCK_NB) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(OWNER_POLL);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_held_until_it_is_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("owner.lock");
        assert!(is_locked(&path).is_err());
        let lock = FileLock::create(&path).unwrap();
        assert!(is_locked(&path).unwrap());
        assert!(FileLock::create(&path).is_err());
        assert_eq!(
            FileLock::take(&path).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        let waiting = open_for_wait(&path).unwrap();
        let (released_tx, released_rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            wait_until_released(&waiting).unwrap();
            released_tx.send(()).unwrap();
        });
        assert!(
            released_rx
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_err()
        );
        drop(lock);
        waiter.join().unwrap();
        assert!(!is_locked(&path).unwrap());

        // A file that exists already is locked only on request, and never created by it.
        assert!(FileLock::create(&path).is_err());
        let lock = FileLock::take(&path).unwrap();
        assert!(is_locked(&path).unwrap());
        drop(lock);
        assert!(FileLock::take(&temp.path().join("missing.lock")).is_err());
    }

    #[test]
    fn a_child_process_does_not_keep_a_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("owner.lock");
        let lock = FileLock::create(&path).unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        drop(lock);
        let locked = is_locked(&path);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!locked.unwrap());
    }

    #[test]
    fn a_link_is_not_a_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("owner.lock");
        let _lock = FileLock::create(&path).unwrap();
        let link = temp.path().join("link.lock");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(is_locked(&link).is_err());
        assert!(FileLock::take(&link).is_err());
        assert!(FileLock::wait(&link, Duration::ZERO, &|| false).is_err());
    }

    #[test]
    fn waiting_for_a_lock_ends_with_the_lock_the_limit_or_a_cancellation() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("store.lock");
        let limit = Duration::from_secs(30);
        let held = FileLock::wait(&path, limit, &|| false).unwrap();

        let error = FileLock::wait(&path, Duration::from_millis(50), &|| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);

        let asked = std::cell::Cell::new(0);
        let cancel = || {
            asked.set(asked.get() + 1);
            asked.get() > 3
        };
        let error = FileLock::wait(&path, limit, &cancel).unwrap_err();
        assert!(crate::attempt::io_error_is_clean_cancellation(&error));

        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| FileLock::wait(&path, limit, &|| false));
            std::thread::sleep(Duration::from_millis(50));
            drop(held);
            waiter.join().unwrap().unwrap();
        });
    }

    #[test]
    fn a_lock_made_for_children_lasts_until_the_last_of_them_ends() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("build.lock");
        let lock = FileLock::create_for_children(&path).unwrap();
        // The shell ends at once. Its child, which nobody waits for, goes on until it is told.
        let go = temp.path().join("go");
        let script = "while [ ! -e \"$0\" ]; do /bin/sleep 0.02; done &";
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .arg(&go)
            .status()
            .unwrap();
        assert!(status.success());
        drop(lock);
        assert!(is_locked(&path).unwrap());
        std::fs::write(&go, "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_locked(&path).unwrap() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(RETRY);
        }
    }
}
