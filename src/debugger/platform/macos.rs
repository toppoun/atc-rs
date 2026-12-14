//! macOS: `flock`, FIFOs, process groups, and kqueue.

pub(in crate::debugger) mod fifo;
pub(in crate::debugger) mod guard;
pub(in crate::debugger) mod host;
pub(in crate::debugger) mod lock;
pub(in crate::debugger) mod process;
pub(in crate::debugger) mod reclaim;
mod wake;

use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

use super::EndEvidence;
use crate::debugger::bridge::{AdapterEnd, AdapterResult};

/// A host outlives its adapter and the editor, and records every end, also that of the editor.
/// So its record is the end, and without one the host itself was lost.
pub(in crate::debugger) fn judge_end(evidence: EndEvidence) -> Option<AdapterEnd> {
    evidence.recorded
}

/// Whether the result of a host says that nothing of its adapter runs any more. A host here sees
/// every process of its group end before it records that, and the owner takes its word, alive or
/// not. Windows has no such function: see the module of the platforms.
pub(in crate::debugger) fn host_proved_end(result: &AdapterResult) -> bool {
    result.left.reclaimed
}

/// Turns the `-1` of a system call into the error it left in `errno`.
fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// A pipe: its receiving end, which a started program inherits, and its sending end, which
/// it does not.
fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for both descriptors, which nothing else owns afterwards.
    let (receiver, sender) = unsafe {
        check(libc::pipe(ends.as_mut_ptr()))?;
        (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
    };
    // SAFETY: plain system call on an open descriptor.
    check(unsafe { libc::fcntl(sender.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    Ok((receiver, sender))
}
