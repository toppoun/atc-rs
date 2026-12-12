//! Waits for the end of processes, the release of a lock, and signals at the same time.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::sync::Arc;
use std::time::Duration;

use super::check;
use super::lock;

/// Identifies the one user event of a [`Waker`].
const RELEASED: libc::uintptr_t = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wake {
    Exited(libc::pid_t),
    Signal(libc::c_int),
    /// Nobody holds the watched lock any more.
    Released,
}

pub(super) struct Waker {
    queue: Arc<OwnedFd>,
}

impl Waker {
    pub(super) fn new() -> io::Result<Self> {
        // SAFETY: kqueue returns a new descriptor that nothing else owns.
        let queue = unsafe { OwnedFd::from_raw_fd(check(libc::kqueue())?) };
        // SAFETY: plain system call on an open descriptor.
        check(unsafe { libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
        Ok(Self {
            queue: Arc::new(queue),
        })
    }

    /// Reports the end of `pid` once. `false` when the process is already gone.
    pub(super) fn watch_exit(&self, pid: libc::pid_t) -> io::Result<bool> {
        let added = register(
            &self.queue,
            pid as libc::uintptr_t,
            libc::EVFILT_PROC,
            libc::EV_ADD | libc::EV_ONESHOT,
            libc::NOTE_EXIT,
        );
        match added {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(false),
            result => result.map(|()| true),
        }
    }

    /// Reports `signal` instead of letting it end the process. Programs started by this
    /// process get the default behavior back.
    pub(super) fn watch_signal(&self, signal: libc::c_int) -> io::Result<()> {
        extern "C" fn ignore(_: libc::c_int) {}

        register(
            &self.queue,
            signal as libc::uintptr_t,
            libc::EVFILT_SIGNAL,
            libc::EV_ADD,
            0,
        )?;
        // SAFETY: the action is initialized and the handler does nothing. A handler, unlike
        // SIG_IGN, is reset to the default in a program started with exec.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignore as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            check(libc::sigaction(signal, &action, std::ptr::null_mut()))?;
        }
        Ok(())
    }

    /// Reports when nobody holds the exclusive lock of `file`. Waits on its own thread,
    /// which lives until then or until the process ends.
    pub(super) fn watch_release(&self, file: File) -> io::Result<()> {
        register(
            &self.queue,
            RELEASED,
            libc::EVFILT_USER,
            libc::EV_ADD | libc::EV_ONESHOT,
            0,
        )?;
        let queue = Arc::clone(&self.queue);
        std::thread::Builder::new()
            .name("debugger-owner".into())
            .spawn(move || {
                // An error means that the lock cannot be watched: treat it as released.
                let _ = lock::wait_until_released(&file);
                let _ = register(&queue, RELEASED, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER);
            })?;
        Ok(())
    }

    /// The next event, or `None` after `timeout`.
    pub(super) fn wait(&self, timeout: Option<Duration>) -> io::Result<Option<Wake>> {
        let timeout = timeout.map(|timeout| libc::timespec {
            tv_sec: timeout.as_secs().min(i32::MAX as u64) as libc::time_t,
            tv_nsec: timeout.subsec_nanos().into(),
        });
        let timeout = timeout
            .as_ref()
            .map_or(std::ptr::null(), std::ptr::from_ref);
        loop {
            let mut event = event(0, 0, 0, 0);
            // SAFETY: `event` has room for the one event asked for.
            let count = check(unsafe {
                libc::kevent(
                    self.queue.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    &raw mut event,
                    1,
                    timeout,
                )
            });
            return match count {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => Err(error),
                Ok(0) => Ok(None),
                Ok(_) => Ok(match event.filter {
                    libc::EVFILT_PROC => Some(Wake::Exited(event.ident as libc::pid_t)),
                    libc::EVFILT_SIGNAL => Some(Wake::Signal(event.ident as libc::c_int)),
                    _ => Some(Wake::Released),
                }),
            };
        }
    }
}

fn event(ident: libc::uintptr_t, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    libc::kevent {
        ident,
        filter,
        flags,
        fflags,
        data: 0,
        udata: std::ptr::null_mut(),
    }
}

fn register(
    queue: &OwnedFd,
    ident: libc::uintptr_t,
    filter: i16,
    flags: u16,
    fflags: u32,
) -> io::Result<()> {
    let change = event(ident, filter, flags, fflags);
    // SAFETY: one valid change is passed and no event is asked for.
    check(unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &raw const change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::platform::FileLock;
    use std::process::Command;

    #[test]
    fn reports_ended_processes_and_released_locks() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("owner.lock");
        let held = FileLock::create(&path).unwrap();
        let waker = Waker::new().unwrap();
        waker
            .watch_release(lock::open_for_wait(&path).unwrap())
            .unwrap();
        assert_eq!(waker.wait(Some(Duration::from_millis(20))).unwrap(), None);

        let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let pid = child.id() as libc::pid_t;
        assert!(waker.watch_exit(pid).unwrap());
        child.kill().unwrap();
        let limit = Some(Duration::from_secs(10));
        assert_eq!(waker.wait(limit).unwrap(), Some(Wake::Exited(pid)));
        child.wait().unwrap();
        assert!(!waker.watch_exit(pid).unwrap());

        drop(held);
        assert_eq!(waker.wait(limit).unwrap(), Some(Wake::Released));
    }
}
