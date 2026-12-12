//! Ends the process group of one debugged program.
//!
//! The launch hook starts a guard while the program is still stopped before its first
//! instruction. The guard joins the program's process group, so the group cannot become
//! another one while the guard lives, and the only signal it ever sends goes to its own
//! group. It ends the group when the program, the adapter, or the debug server ends, or
//! when the owner of the session is gone.
//!
//! Without a guard, nobody could tell later whether the group with this number is still the
//! program's, and so nobody could end it. The guard is therefore two processes that also
//! watch each other: if one disappears, the other one is still a member and ends the group.
//!
//! A descendant that left the group (`setsid`, `setpgid`) is not reached. A program that a
//! debugger has stopped only dies once the debug server ends; the adapter host sees to that.

use std::fs::File;
use std::io::{self, Read as _, Write as _};

use super::wake::{Wake, Waker};
use super::{check, lock, pipe, process};
use crate::debugger::bridge::{self, GuardRecord, ProcessId, Unguarded};
use crate::debugger::store::{SessionDir, Store};
use crate::debugger::types::{ExecutionGeneration, Nonce, SessionId};

/// Printed once the program is guarded.
const READY: &str = "ready";

#[derive(Debug, Clone)]
pub(in crate::debugger) struct Arguments {
    pub(in crate::debugger) session: SessionId,
    pub(in crate::debugger) generation: ExecutionGeneration,
    pub(in crate::debugger) nonce: Nonce,
    pub(in crate::debugger) program: ProcessId,
}

/// Returns only if the program could not be guarded. The hook then ends the program.
pub(in crate::debugger) fn run(arguments: &Arguments) -> io::Result<()> {
    let store = Store::open()?;
    let directory = SessionDir::open(&store.sessions, &arguments.session)?;
    let program = arguments.program;
    let gone = || io::Error::new(io::ErrorKind::NotFound, "the program is already gone");
    if !process::is_running(program) {
        return Err(gone());
    }
    // SAFETY: plain system calls. The program exists, so this is the group it leads.
    unsafe {
        check(libc::setpgid(0, program.pid))?;
        // A program that signals its own group must not end its guard.
        for signal in [
            libc::SIGHUP,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGTERM,
            libc::SIGUSR1,
            libc::SIGUSR2,
        ] {
            libc::signal(signal, libc::SIG_IGN);
        }
    }
    let debug_server = process::parent_of(program.pid)?
        .map(process::identify)
        .transpose()?
        .flatten()
        .ok_or_else(gone)?;
    // The program still has its number, so the group that was joined is its own.
    if !process::is_running(program) {
        return Err(gone());
    }

    // SAFETY: plain system call.
    let adapter = unsafe { libc::getppid() };
    let watched = [program.pid, debug_server.pid, adapter];
    let (receiver, sender) = pipe()?;
    // SAFETY: this process has only one thread so far, so its copy can go on like any other
    // process.
    let partner = check(unsafe { libc::fork() })?;
    let record = |kind| bridge::numbered(arguments.generation.0, kind);
    let end_program = |wake: Option<Wake>, partner| {
        // Not when the program ended first and the other half just acted on that.
        if wake == Some(Wake::Exited(partner)) && process::is_running(program) {
            let nonce = arguments.nonce.clone();
            // Without this record the program still ends, only nobody learns why.
            let _ = directory
                .generations
                .publish(&record("unguarded"), &Unguarded { nonce });
        }
        // SAFETY: signals this process's own group, which ends this process as well.
        unsafe { libc::kill(0, libc::SIGKILL) };
    };
    if partner == 0 {
        drop(receiver);
        // SAFETY: plain system call.
        let first = unsafe { libc::getppid() };
        let ready = || File::from(sender).write_all(&[1]);
        let wake = watch(&directory, &watched, first, ready);
        end_program(wake.unwrap_or_default(), first);
        std::process::exit(1);
    }
    drop(sender);
    // The program is guarded when both watch. From here on, leaving this process without
    // ending the group makes the partner end it.
    let ready = || {
        File::from(receiver).read_exact(&mut [0])?;
        directory.generations.publish(
            &record("guard"),
            &GuardRecord {
                nonce: arguments.nonce.clone(),
                debug_server,
            },
        )?;
        writeln!(io::stdout(), "{READY}")?;
        io::stdout().flush()
    };
    let wake = watch(&directory, &watched, partner, ready)?;
    end_program(wake, partner);
    Err(io::Error::other("the process group could not be ended"))
}

/// Returns when one of the processes or the owner of the session is gone, with the one that
/// was noticed. Calls `ready` once all of them are watched.
fn watch(
    directory: &SessionDir,
    watched: &[libc::pid_t],
    partner: libc::pid_t,
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<Option<Wake>> {
    let waker = Waker::new()?;
    waker.watch_release(lock::open_for_wait(&directory.owner_lock())?)?;
    for &pid in watched.iter().chain([&partner]) {
        if !waker.watch_exit(pid)? {
            return Ok(Some(Wake::Exited(pid)));
        }
    }
    ready()?;
    waker.wait(None)
}
