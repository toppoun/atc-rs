//! Locks over a whole file with `LockFileEx`. The system releases them when the process that took
//! them ends, however it ends. Where this differs from `flock` on macOS:
//!
//! - **A lock belongs to the process that took it.** A child that inherited the handle does not
//!   keep the lock when that process closes its own or ends. So nothing here makes a lock "for
//!   children": whoever builds holds `build.lock` alone, and a free one says only that this atc is
//!   gone. That its compiler ends too is up to the job object that the runner starts it in.
//! - **Looking at a lock takes it for a moment**, shared. Looks do not disturb each other, but an
//!   exclusive lock cannot be taken in that moment. [`FileLock::create`] tries again for a moment,
//!   since a file that it has just made can be looked at before it is locked (O-2 of DBG1-WC-1).
//!   [`FileLock::take`] is only for locks that nobody looks at yet, and whoever can meet others
//!   uses [`FileLock::wait`].
//! - **The file cannot be removed or renamed while the lock is held**, so no second file with the
//!   same name can be locked meanwhile. Its contents cannot be read either; lock files are empty.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use crate::attempt::clean_cancellation_io_error;

/// How often a lock that another process holds is looked at again.
const RETRY: Duration = Duration::from_millis(20);

/// How long a file that was just made may stay locked by others: by looks, and by the owner of a
/// session that gives up an adapter number under the lock of that number (`host::skip`).
const CREATE_LIMIT: Duration = Duration::from_secs(1);

/// An exclusive lock held until this value is dropped or the process ends.
#[derive(Debug)]
pub(in crate::debugger) struct FileLock {
    _file: File,
    /// Where it was taken, for whoever has to tell whose lock it is.
    path: PathBuf,
}

impl FileLock {
    /// Creates `path` and locks it. Fails if the path exists, and with an error of the kind
    /// `WouldBlock` if others keep the new file locked for longer than a moment. The file then
    /// stays: whoever made it is the only one that would lock it for itself, and its name is not
    /// used for anything else.
    pub(in crate::debugger) fn create(path: &Path) -> io::Result<Self> {
        Self::acquire_made(open(path, holder().create_new(true))?, path, CREATE_LIMIT)
    }

    /// Locks a file that this process has just made, and that others may look at meanwhile.
    fn acquire_made(file: File, path: &Path, limit: Duration) -> io::Result<Self> {
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self::held(file, path)),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) => {}
            }
            let left = limit.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("others keep the new lock {} locked", path.display()),
                ));
            }
            std::thread::sleep(left.min(RETRY));
        }
    }

    /// Locks `path`, which exists and which nobody else locks. Does not wait: a held lock is an
    /// error of the kind `WouldBlock`.
    pub(in crate::debugger) fn take(path: &Path) -> io::Result<Self> {
        Self::acquire(open(path, &mut holder())?, path)
    }

    /// Opens or creates `path` and waits for the lock, at most for `limit` (an error of the
    /// kind `TimedOut`) and only until `is_cancelled`.
    ///
    /// Another program that has the file open without sharing it (a backup or a virus scanner, for
    /// example) keeps it from being opened at all. That is waited for the same way, within the same
    /// limit and only until `is_cancelled` (O-4 of DBG1_WC1_REVIEW_R1.md): it is no other kind of
    /// failure than a lock that another process holds. Every other error of the open ends this at
    /// once, as before.
    pub(in crate::debugger) fn wait(
        path: &Path,
        limit: Duration,
        is_cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        let started = Instant::now();
        let mut file = None;
        loop {
            if is_cancelled() {
                return Err(clean_cancellation_io_error());
            }
            if file.is_none() {
                match open(path, holder().create(true).truncate(false)) {
                    Ok(opened) => file = Some(opened),
                    Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {}
                    Err(error) => return Err(error),
                }
            }
            if let Some(opened) = &file {
                match opened.try_lock() {
                    Ok(()) => return Ok(Self::held(file.take().unwrap(), path)),
                    Err(TryLockError::Error(error)) => return Err(error),
                    Err(TryLockError::WouldBlock) => {}
                }
            }
            let left = limit.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    match file {
                        Some(_) => format!("another process holds the lock {}", path.display()),
                        None => format!(
                            "another program has the lock {} open without sharing it",
                            path.display()
                        ),
                    },
                ));
            }
            std::thread::sleep(left.min(RETRY));
        }
    }

    fn acquire(file: File, path: &Path) -> io::Result<Self> {
        file.try_lock()?;
        Ok(Self::held(file, path))
    }

    fn held(file: File, path: &Path) -> Self {
        Self {
            _file: file,
            path: path.to_path_buf(),
        }
    }

    /// The path that the lock was taken at.
    pub(in crate::debugger) fn path(&self) -> &Path {
        &self.path
    }
}

/// Without sharing it for deletion, so that the name stays with the locked file.
fn holder() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    options
}

/// Opens a lock file, never what a link in its place names. The handle is not inheritable.
fn open(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    let file = options
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a lock file: {}", path.display()),
        ));
    }
    Ok(file)
}

/// Whether another open file holds the exclusive lock of `path`. A free lock says only that
/// the holder is gone, not what it left behind. An error says nothing.
pub(in crate::debugger) fn is_locked(path: &Path) -> io::Result<bool> {
    // Shared for everything: a look must not stop a removal any longer than it has to.
    match open(path, OpenOptions::new().read(true))?.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::platform::windows::process::Process;
    use crate::debugger::platform::windows::test_support::{Helper, wait_until};
    use std::io::Write as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const PATH: &str = "ATC_TEST_LOCK";
    const HANDLE: &str = "ATC_TEST_LOCK_HANDLE";
    const LIMIT: Duration = Duration::from_secs(30);

    fn lock_path(temp: &tempfile::TempDir, name: &str) -> PathBuf {
        temp.path().join(name)
    }

    /// Holds the lock until it is told to release it, or until its standard input ends.
    #[test]
    #[ignore = "launched as a child process by lock tests"]
    fn holder_helper() {
        let path = PathBuf::from(std::env::var_os(PATH).unwrap());
        let mut lock = Some(FileLock::wait(&path, LIMIT, &|| false).unwrap());
        println!("held");
        for line in io::stdin().lines() {
            match line.unwrap().as_str() {
                "release" => {
                    lock = None;
                    println!("released");
                }
                "child" => println!("child {}", start_heir(&path, lock.as_ref().unwrap())),
                other => panic!("{other}"),
            }
        }
    }

    /// Starts a process that inherits the handle of the lock and outlives this one.
    #[allow(clippy::zombie_processes)]
    fn start_heir(path: &Path, lock: &FileLock) -> u32 {
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

        let handle = lock._file.as_raw_handle();
        // SAFETY: plain system call on an open handle. This process runs nothing but this test.
        let made =
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
        assert_ne!(made, 0);
        Helper::command(module_path!(), "heir_helper")
            .env(PATH, path)
            .env(HANDLE, (handle as usize).to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
            .id()
    }

    /// Uses the inherited handle only when it is told to, to show that it has one.
    #[test]
    #[ignore = "launched as a child process by lock tests"]
    fn heir_helper() {
        let path = PathBuf::from(std::env::var_os(PATH).unwrap());
        let handle = std::env::var(HANDLE).unwrap().parse::<usize>().unwrap();
        // SAFETY: the parent made this handle inheritable for this process.
        let file = unsafe { File::from_raw_handle(handle as *mut _) };
        let deadline = Instant::now() + LIMIT;
        while !path.with_extension("end").exists() && Instant::now() < deadline {
            if path.with_extension("lock-it").exists() && !path.with_extension("locked").exists() {
                file.try_lock().unwrap();
                std::fs::write(path.with_extension("locked"), "").unwrap();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn start_holder(path: &Path) -> Helper {
        let mut holder =
            Helper::start(Helper::command(module_path!(), "holder_helper").env(PATH, path));
        holder.expect("held");
        holder
    }

    #[test]
    fn a_lock_is_held_until_it_is_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "owner.lock");
        assert!(is_locked(&path).is_err());
        let lock = FileLock::create(&path).unwrap();
        assert!(is_locked(&path).unwrap());
        assert_eq!(
            FileLock::create(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            FileLock::take(&path).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // The name stays with the locked file.
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(&path, lock_path(&temp, "other")).is_err());
        drop(lock);
        assert!(!is_locked(&path).unwrap());

        // A file that exists already is locked only on request, and never created by it.
        assert!(FileLock::create(&path).is_err());
        let lock = FileLock::take(&path).unwrap();
        assert!(is_locked(&path).unwrap());
        drop(lock);
        assert!(FileLock::take(&lock_path(&temp, "missing.lock")).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_lock_of_another_process_ends_with_it_however_it_ends() {
        let temp = tempfile::tempdir().unwrap();
        for is_killed in [false, true] {
            let path = lock_path(&temp, &format!("{is_killed}.lock"));
            std::fs::write(&path, "").unwrap();
            let mut holder = start_holder(&path);
            assert!(is_locked(&path).unwrap());
            assert_eq!(
                FileLock::take(&path).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            if is_killed {
                holder.child.kill().unwrap();
            } else {
                holder.child.stdin.take();
            }
            holder.child.wait().unwrap();
            assert!(wait_until(LIMIT, || !is_locked(&path).unwrap()));
            drop(FileLock::take(&path).unwrap());
        }
    }

    /// Why `build.lock` cannot tell whether the compiler still runs.
    #[test]
    fn a_lock_ends_with_its_process_even_if_a_child_has_the_handle() {
        let temp = tempfile::tempdir().unwrap();
        for is_killed in [false, true] {
            let path = lock_path(&temp, &format!("{is_killed}.lock"));
            let mut holder = start_holder(&path);
            holder.tell("child");
            let heir = holder.expect("child ").parse::<i32>().unwrap();
            let heir = Process::with_number(heir).unwrap().unwrap();
            assert!(is_locked(&path).unwrap());

            if is_killed {
                holder.child.kill().unwrap();
                holder.child.wait().unwrap();
            } else {
                holder.tell("release");
                holder.expect("released");
            }
            assert!(wait_until(LIMIT, || !is_locked(&path).unwrap()));
            assert!(!heir.has_ended().unwrap());

            // The child does have the file open, and can lock it itself.
            std::fs::write(path.with_extension("lock-it"), "").unwrap();
            assert!(wait_until(LIMIT, || path.with_extension("locked").exists()));
            assert!(is_locked(&path).unwrap());
            std::fs::write(path.with_extension("end"), "").unwrap();
            assert!(heir.wait(LIMIT).unwrap());
            assert!(wait_until(LIMIT, || !is_locked(&path).unwrap()));
        }
    }

    #[test]
    fn an_ordinary_child_does_not_get_the_handle() {
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};

        let temp = tempfile::tempdir().unwrap();
        let lock = FileLock::create(&lock_path(&temp, "owner.lock")).unwrap();
        let mut flags = u32::MAX;
        // SAFETY: plain system call on an open handle with a valid output.
        let read = unsafe { GetHandleInformation(lock._file.as_raw_handle(), &mut flags) };
        assert_ne!(read, 0);
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    }

    #[test]
    fn looking_at_a_lock_never_looks_like_holding_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "owner.lock");
        let look = |expected: bool| {
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        for _ in 0..1000 {
                            assert_eq!(is_locked(&path).unwrap(), expected);
                        }
                    });
                }
            });
        };
        let holder = start_holder(&path);
        look(true);
        drop(holder);
        assert!(wait_until(LIMIT, || !is_locked(&path).unwrap()));
        look(false);
    }

    /// A look is a shared lock. Without a pause between them, it is there most of the time.
    #[test]
    fn a_lock_can_be_waited_for_but_not_taken_while_others_look() {
        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "store.lock");
        std::fs::write(&path, "").unwrap();

        let looking = open(&path, OpenOptions::new().read(true)).unwrap();
        looking.try_lock_shared().unwrap();
        assert_eq!(
            FileLock::take(&path).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // Another one that looks is not disturbed.
        assert!(!is_locked(&path).unwrap());
        drop(looking);

        let stop = AtomicBool::new(false);
        let looks = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) {
                        is_locked(&path).unwrap();
                        looks.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            let taken = std::panic::catch_unwind(|| {
                assert!(wait_until(LIMIT, || looks.load(Ordering::Relaxed) > 100));
                for _ in 0..20 {
                    drop(FileLock::wait(&path, LIMIT, &|| false).unwrap());
                    // It may fail, but only in this way.
                    if let Err(error) = FileLock::take(&path) {
                        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                    }
                }
            });
            stop.store(true, Ordering::Relaxed);
            taken.unwrap();
        });
    }

    /// O-2 of DBG1-WC-1: a look in the moment between making a lock file and locking it used to
    /// make `create` fail, and to leave a file that nobody would lock. Now the maker tries again
    /// for a moment, and if others keep it locked for longer, it fails and the file stays.
    #[test]
    fn a_new_lock_that_others_look_at_is_taken_once_they_stop() {
        let temp = tempfile::tempdir().unwrap();
        for (look, is_taken) in [(Duration::from_millis(150), true), (LIMIT, false)] {
            let path = lock_path(&temp, &format!("{is_taken}.lock"));
            let made = open(&path, holder().create_new(true)).unwrap();
            let looking = open(&path, OpenOptions::new().read(true)).unwrap();
            looking.try_lock_shared().unwrap();
            let started = Instant::now();
            let lock = std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(look.min(CREATE_LIMIT * 2));
                    drop(looking);
                });
                FileLock::acquire_made(made, &path, CREATE_LIMIT)
            });
            let waited = started.elapsed();
            match lock {
                Ok(lock) => {
                    assert!(is_taken);
                    assert!(waited >= Duration::from_millis(100), "{waited:?}");
                    assert!(is_locked(&path).unwrap());
                    drop(lock);
                }
                Err(error) => {
                    assert!(!is_taken);
                    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                    assert!(waited >= CREATE_LIMIT && waited < LIMIT, "{waited:?}");
                    // The file stays, unlocked, and no other `create` takes its name.
                    assert!(!is_locked(&path).unwrap());
                    assert_eq!(
                        FileLock::create(&path).unwrap_err().kind(),
                        io::ErrorKind::AlreadyExists
                    );
                }
            }
        }
    }

    #[test]
    fn of_several_processes_one_has_the_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "store.lock");
        let first = start_holder(&path);
        let mut second =
            Helper::start(Helper::command(module_path!(), "holder_helper").env(PATH, &path));
        let error = FileLock::wait(&path, Duration::from_millis(300), &|| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        // The one that waited gets it, whatever ended the first one.
        drop(first);
        second.expect("held");
        assert!(is_locked(&path).unwrap());
        second.tell("release");
        second.expect("released");
        FileLock::wait(&path, LIMIT, &|| false).unwrap();
    }

    #[test]
    fn waiting_for_a_lock_ends_with_the_lock_the_limit_or_a_cancellation() {
        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "store.lock");
        let held = FileLock::wait(&path, LIMIT, &|| false).unwrap();

        let started = Instant::now();
        let limit = Duration::from_millis(50);
        let error = FileLock::wait(&path, limit, &|| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= limit);
        assert!(started.elapsed() < LIMIT);

        let asked = std::cell::Cell::new(0);
        let cancel = || {
            asked.set(asked.get() + 1);
            asked.get() > 3
        };
        let error = FileLock::wait(&path, LIMIT, &cancel).unwrap_err();
        assert!(crate::attempt::io_error_is_clean_cancellation(&error));
        // A cancellation counts also when the lock is free.
        drop(held);
        let error = FileLock::wait(&path, LIMIT, &|| true).unwrap_err();
        assert!(crate::attempt::io_error_is_clean_cancellation(&error));
        assert!(!is_locked(&path).unwrap());
    }

    /// O-4 of DBG1_WC1_REVIEW_R1.md: another program that has the file open without sharing it is
    /// waited for like a lock that another process holds, within the same limit and only until a
    /// cancellation, and the lock is taken once it lets go.
    #[test]
    fn a_lock_file_that_another_program_keeps_open_is_waited_for_within_the_limit() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "store.lock");
        drop(FileLock::wait(&path, LIMIT, &|| false).unwrap());
        let exclusive = || {
            OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&path)
                .unwrap()
        };

        let kept = exclusive();
        let started = Instant::now();
        let limit = Duration::from_millis(100);
        let error = FileLock::wait(&path, limit, &|| false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(error.to_string().contains("without sharing it"), "{error}");
        assert!(started.elapsed() >= limit);
        assert!(started.elapsed() < LIMIT);

        let asked = std::cell::Cell::new(0);
        let cancel = || {
            asked.set(asked.get() + 1);
            asked.get() > 3
        };
        let error = FileLock::wait(&path, LIMIT, &cancel).unwrap_err();
        assert!(crate::attempt::io_error_is_clean_cancellation(&error));
        assert_eq!(asked.get(), 4);

        // It lets go while the lock is waited for.
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(kept);
        });
        let started = Instant::now();
        let lock = FileLock::wait(&path, LIMIT, &|| false).unwrap();
        assert!(started.elapsed() < LIMIT);
        releaser.join().unwrap();
        assert_eq!(lock.path(), path);
        drop(lock);

        // Other errors of the open end the wait at once.
        let directory = lock_path(&temp, "directory");
        std::fs::create_dir(&directory).unwrap();
        let started = Instant::now();
        let error = FileLock::wait(&directory, LIMIT, &|| false).unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(started.elapsed() < LIMIT / 2);
        drop(exclusive());
    }

    #[test]
    fn a_link_or_a_directory_is_not_a_lock() {
        let temp = tempfile::tempdir().unwrap();
        let path = lock_path(&temp, "owner.lock");
        drop(FileLock::create(&path).unwrap());
        let refused = |other: &Path| {
            assert!(is_locked(other).is_err());
            assert!(FileLock::take(other).is_err());
            assert!(FileLock::create(other).is_err());
            assert!(FileLock::wait(other, Duration::ZERO, &|| false).is_err());
        };
        let directory = lock_path(&temp, "directory");
        std::fs::create_dir(&directory).unwrap();
        refused(&directory);

        let junction = lock_path(&temp, "junction.lock");
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&junction, &directory])
            .output()
            .unwrap();
        assert!(made.status.success());
        refused(&junction);
        std::fs::remove_dir(&junction).unwrap();

        // Links to files need a permission that not every account has.
        let target = lock_path(&temp, "created-through-the-link");
        for (link, target) in [("link.lock", &path), ("dangling.lock", &target)] {
            let link = lock_path(&temp, link);
            match std::os::windows::fs::symlink_file(target, &link) {
                Ok(()) => refused(&link),
                Err(error) if matches!(error.raw_os_error(), Some(5 | 50 | 1314)) => {
                    let _ = writeln!(io::stderr(), "not tested without the right: {error}");
                }
                Err(error) => panic!("{error}"),
            }
        }
        assert!(!target.exists());
    }
}
