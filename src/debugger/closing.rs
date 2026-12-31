//! What the end of its terminal does to the debug sessions of this atc (Windows).
//!
//! When the terminal of a process closes, Windows tells the process so and ends it about 5 s later,
//! whatever it does. The Watch hears of it here ([`end_with_the_terminal`]) and not in its loops,
//! because those wait: for the end of normal tests, for an editor in the terminal, for a dialog.
//! `atc debugger start` has a handler of its own.
//!
//! [`SESSIONS`] lists every session of this process, from before its thread starts until everything
//! of it was cleaned up. Whether a session starts and whether the terminal was closed is decided
//! under one lock, so a session that starts at the same time is either refused or on the list, and
//! then it is ended. The list only asks: each session ends itself, on its own thread, as it does for
//! everybody else who asks. Nothing waits for a session, a process, or a file under the lock.

use std::io;
use std::sync::{Mutex, MutexGuard, Once, OnceLock, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Console::{
    CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT, SetConsoleCtrlHandler,
};
use windows_sys::core::BOOL;

use super::owner::EndHandle;

/// How long a closed terminal keeps this process for the end of its sessions, from the first notice
/// on. The process is to be gone 4 s after that, and Windows needs a moment to end it. What is not
/// done by then is left to the hosts, which end their jobs once the lock of the owner is gone, and
/// to a later atc.
const LIMIT: Duration = Duration::from_millis(3800);

const POLL: Duration = Duration::from_millis(10);

/// The sessions of this process.
static SESSIONS: Sessions = Sessions::new();

/// Puts a session on the list of this process. See [`Sessions::enter`].
pub(super) fn enter(end: EndHandle) -> io::Result<Entry> {
    SESSIONS.enter(end)
}

/// The sessions that are not over. Once closed, it takes no more.
pub(super) struct Sessions {
    /// When the first notice came. The one deadline counts from it.
    noticed: OnceLock<Instant>,
    state: Mutex<State>,
}

struct State {
    closed: bool,
    /// The number of the last entry.
    last: u64,
    live: Vec<(u64, EndHandle)>,
}

/// Keeps a session on the list until it is dropped, on the thread of the session after everything
/// else of it.
pub(super) struct Entry {
    sessions: &'static Sessions,
    number: u64,
}

impl Sessions {
    pub(super) const fn new() -> Self {
        Self {
            noticed: OnceLock::new(),
            state: Mutex::new(State {
                closed: false,
                last: 0,
                live: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` while somebody else has the lock.
    fn try_lock(&self) -> Option<MutexGuard<'_, State>> {
        match self.state.try_lock() {
            Ok(state) => Some(state),
            Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Puts the session that `end` ends on the list. Refuses it once the terminal was closed.
    pub(super) fn enter(&'static self, end: EndHandle) -> io::Result<Entry> {
        let mut state = self.lock();
        if state.closed {
            return Err(io::Error::other("the terminal of atc was closed"));
        }
        state.last += 1;
        let number = state.last;
        state.live.push((number, end));
        Ok(Entry {
            sessions: self,
            number,
        })
    }

    /// The terminal is closed: from now on no session starts, and those that there are end without
    /// the editor. Waits until they are over, but at most for `limit` from the first notice on, which
    /// also bounds the wait for the lock. Returns whether they are over; `false` says only that
    /// nobody knows.
    pub(super) fn close(&self, limit: Duration) -> bool {
        let now = Instant::now();
        let deadline = *self.noticed.get_or_init(|| now) + limit;
        loop {
            if let Some(mut state) = self.try_lock() {
                if !std::mem::replace(&mut state.closed, true) {
                    state.live.iter().for_each(|(_, end)| end.force());
                }
                if state.live.is_empty() {
                    return true;
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(left.min(POLL));
        }
    }

    /// What Windows tells the process. Never handled here: the next handler gets it, and the last
    /// one, which is that of Windows, ends the process. `Ctrl+C` and `Ctrl+Break` go there at once.
    pub(super) fn hear(&self, event: u32, limit: Duration) -> BOOL {
        if matches!(
            event,
            CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
        ) {
            self.close(limit);
        }
        0
    }
}

#[cfg(test)]
impl Sessions {
    /// A list of its own for a test, since one that was closed stays so.
    pub(super) fn leaked() -> &'static Self {
        Box::leak(Box::new(Self::new()))
    }

    pub(super) fn count(&self) -> usize {
        self.lock().live.len()
    }

    pub(super) fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Keeps the lock until it is dropped.
    pub(super) fn held(&self) -> impl Sized + '_ {
        self.lock()
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut state = self.sessions.lock();
        let left = (state.live.iter())
            .position(|(number, _)| *number == self.number)
            .map(|index| state.live.swap_remove(index));
        drop(state);
        drop(left);
    }
}

/// From now on, the end of the terminal ends the sessions of this process before the process.
/// Without a session nothing changes. Fails if Windows does not take the handler; the end of the
/// terminal then ends the process at once, as it does without this.
pub(crate) fn end_with_the_terminal() -> io::Result<()> {
    unsafe extern "system" fn on_event(event: u32) -> BOOL {
        SESSIONS.hear(event, LIMIT)
    }

    static ONCE: Once = Once::new();
    let mut result = Ok(());
    ONCE.call_once(|| {
        // SAFETY: the handler has the required system ABI and stays valid. Windows calls it on a
        // thread of its own, and it uses only what threads share.
        if unsafe { SetConsoleCtrlHandler(Some(on_event), 1) } == 0 {
            result = Err(io::Error::last_os_error());
        }
    });
    result
}
