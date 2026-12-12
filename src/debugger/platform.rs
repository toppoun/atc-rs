//! Operating system mechanisms of the debugger. A platform provides
//!
//! - a lock that the system releases when its holder ends, however it ends, and one that the
//!   children of its holder keep,
//! - one private sink per output stream and generation, with a cancellable reader,
//! - an adapter host that ends the adapter and the debugged programs without the editor or
//!   the debug protocol, and reports whether they are confirmed to be gone,
//! - process identities that do not confuse a reused process number.
//!
//! Only macOS is implemented.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub(super) use macos::{
    fifo::Sinks,
    guard, host,
    lock::{FileLock, is_locked},
    process::{boot_session, process_number_in_use},
    reclaim::wait_until_gone,
};

#[cfg(all(test, target_os = "macos"))]
pub(super) use macos::process::identify;
