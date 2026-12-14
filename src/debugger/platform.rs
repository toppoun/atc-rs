//! Operating system mechanisms of the debugger. A platform provides
//!
//! - a lock that the system releases when its holder ends, however it ends, and one that the
//!   children of its holder keep,
//! - one private sink per output stream and generation, with a cancellable reader,
//! - an adapter host that ends the adapter and the debugged programs without the editor or
//!   the debug protocol, and reports whether they are confirmed to be gone,
//! - process identities that do not confuse a reused process number.
//!
//! - how an adapter ended, judged from what is known once its host is gone.
//!
//! Only macOS has all of them. Windows has the locks, the sinks, the process identities, the job
//! objects, the accounts, the ledgers, and the adapter host, but not the owner, which is what
//! judges the end of an adapter and what is left. It also decides who may use the state
//! directory, which Unix does with the mode of each directory.

use super::bridge::AdapterEnd;

/// What is known about the end of an adapter when its host is gone.
///
/// Why a session ended, how its adapter ended, how the program ended, and what is left of them
/// are separate facts. This is only about the second one. From it, `judge_end` of a platform
/// makes what the session works with, `None` for a lost host. It has to keep to this:
///
/// - What the editor announced explains an end that nobody recorded. It never hides a failure
///   that is already known: that of a launch is known to the session, and that of an adapter
///   was recorded before the editor could have reacted to it.
/// - A missing record says nothing about processes. Whether they are gone is looked at
///   elsewhere, whatever the judgement is.
#[derive(Debug)]
pub(super) struct EndEvidence {
    /// What the host recorded before it was gone.
    pub(super) recorded: Option<AdapterEnd>,
    /// The editor had announced that it ends this adapter: for a Stop, after the end of the
    /// program, or for a Restart.
    // Read by systems on which the editor can end a host before it recorded anything.
    #[allow(dead_code)]
    pub(super) is_dismissed: bool,
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub(super) use macos::{
    fifo::Sinks,
    guard, host, judge_end,
    lock::{FileLock, is_locked},
    process::{boot_session, process_number_in_use},
    reclaim::wait_until_gone,
};

#[cfg(all(test, target_os = "macos"))]
pub(super) use macos::process::identify;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(super) use windows::access;

// For the owner of a session, which Windows does not have yet, and the command of its host.
#[cfg(windows)]
#[allow(unused_imports)]
pub(super) use windows::{
    account::{Account, Refusal, SameAccount, Support},
    host,
    job::{END_LIMIT, Ending, Job, job_name},
    ledger::{Binding, Ledger, Proof, Prover, Settlement, Tally, Watched},
    lock::{FileLock, is_locked},
    pipe::{Sinks, pipe_name},
    process::{EditorProcess, Process, boot_session, process_number_in_use},
    spawn::{Launch, Suspended},
};
