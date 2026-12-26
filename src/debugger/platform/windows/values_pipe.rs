//! The two pipes of one run through which GDB gets what is visible of the variables, and atc their
//! values (`debugger/values.rs`), with a thread for each of them.
//!
//! They are made like the pipes of the output (`pipe.rs`): only for this user and this computer,
//! under names that nothing had before, and for one process at the other end each. The names have
//! the number of the run, so a pipe that is left of an earlier one is in nobody's way.
//!
//! **Nothing waits for these threads, and nothing of a session depends on them.** They are no part
//! of what permits a run, of what proves its end, or of what lets the next one start. The end of a
//! run only tells them to stop ([`ValuesPipes::drop`]). A thread whose operation cannot be
//! cancelled owns its pipe and its buffer until the system is done with them, as in `pipe.rs`.
//!
//! What GDB sends counts, and it hears of the view, only once the owner has found out that both
//! pipes were opened by a process of the job of the adapter ([`ValuesPipes::check`]).

use std::io;
use std::os::windows::io::{AsRawHandle as _, OwnedHandle};
use std::sync::{Arc, OnceLock};
use std::time::{Instant, SystemTime};

use windows_sys::Win32::Storage::FileSystem::{
    PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND, ReadFile, WriteFile,
};
use windows_sys::Win32::System::Threading::SetEvent;

use super::pipe::{Client, Operation, PIPE_BYTES, event};
use super::process::Process;
use crate::debugger::types::{ExecutionGeneration, SessionId};
use crate::debugger::values::{Feed, Lines};

/// The names of the pipes of a run.
#[derive(Debug)]
pub(in crate::debugger) struct Names {
    /// What is visible: from atc to GDB.
    pub(in crate::debugger) view: String,
    /// The values: from GDB to atc.
    pub(in crate::debugger) values: String,
}

impl Names {
    pub(in crate::debugger) fn new(session: &SessionId, generation: ExecutionGeneration) -> Self {
        let name = |what| format!(r"\\.\pipe\atc-debugger-{session}-{}-{what}", generation.0);
        Self {
            view: name("view"),
            values: name("values"),
        }
    }
}

/// The pipes of a run that goes on.
#[derive(Debug)]
pub(in crate::debugger) struct ValuesPipes {
    feed: Feed,
    cancel: Arc<OwnedHandle>,
    /// Who opened the pipes.
    clients: [Arc<OnceLock<Client>>; 2],
    is_checked: bool,
}

impl ValuesPipes {
    /// Makes both pipes and starts their threads.
    pub(in crate::debugger) fn create(names: &Names, feed: Feed) -> io::Result<Self> {
        let cancel = Arc::new(event()?);
        let view = Operation::on_new_pipe(&names.view, PIPE_ACCESS_OUTBOUND, Arc::clone(&cancel))?;
        let values =
            Operation::on_new_pipe(&names.values, PIPE_ACCESS_INBOUND, Arc::clone(&cancel))?;
        // From here on, dropping this ends what was started.
        let pipes = Self {
            feed,
            cancel,
            clients: Default::default(),
            is_checked: false,
        };
        let [view_client, values_client] = &pipes.clients;
        pipes.start("debugger-view", view, view_client, send)?;
        pipes.start("debugger-values", values, values_client, receive)?;
        Ok(pipes)
    }

    /// Runs `work` on a thread of its own. However it ends, the other one ends as well.
    fn start(
        &self,
        name: &str,
        operation: Operation,
        client: &Arc<OnceLock<Client>>,
        work: fn(&Operation, &Feed) -> io::Result<()>,
    ) -> io::Result<()> {
        let (feed, cancel, client) = (self.feed.clone(), Arc::clone(&self.cancel), client.clone());
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                if let Ok(true) = operation.connect(&client)
                    && feed.wait_until_admitted()
                {
                    let _ = work(&operation, &feed);
                }
                feed.fail();
                set(&cancel);
            })?;
        Ok(())
    }

    /// Lets `is_known` decide about the processes that opened the pipes, once, as soon as both are
    /// open: it gets each process, unless it could not be looked at, and when it was seen. Without
    /// one of them, nothing is ever sent or taken.
    pub(in crate::debugger) fn check(
        &mut self,
        is_known: impl Fn(Option<&Process>, SystemTime) -> bool,
    ) {
        if self.is_checked {
            return;
        }
        let [Some(view), Some(values)] = self.clients.each_ref().map(|client| client.get()) else {
            return;
        };
        self.is_checked = true;
        if [view, values]
            .iter()
            .all(|client| is_known(client.process.as_ref(), client.at))
        {
            self.feed.admit();
        } else {
            self.feed.fail();
            set(&self.cancel);
        }
    }
}

impl Drop for ValuesPipes {
    /// Tells the threads to end, without waiting for that.
    fn drop(&mut self) {
        self.feed.end();
        set(&self.cancel);
    }
}

fn set(event: &OwnedHandle) {
    // SAFETY: plain system call on an open handle.
    unsafe { SetEvent(event.as_raw_handle()) };
}

/// Sends the view, once now and then whenever it changed. One that GDB has not taken yet is
/// followed by the newest one only.
fn send(operation: &Operation, feed: &Feed) -> io::Result<()> {
    let mut known = None;
    while let Some((number, line)) = feed.next_view(known) {
        known = Some(number);
        let mut left = line.as_slice();
        while !left.is_empty() {
            // SAFETY: an open pipe. `line` is not changed or freed before `run` returns, which is
            // once the system is done with it.
            let (written, is_cancelled) = operation.run(|pipe, overlapped| unsafe {
                WriteFile(
                    pipe,
                    left.as_ptr(),
                    u32::try_from(left.len()).unwrap_or(u32::MAX),
                    std::ptr::null_mut(),
                    overlapped,
                )
            });
            let written = written.map_err(|code| io::Error::from_raw_os_error(code as i32))?;
            if is_cancelled {
                return Ok(());
            }
            left = &left[written as usize..];
        }
    }
    Ok(())
}

/// Takes what GDB sends until it ends, or until something comes that GDB never sends.
fn receive(operation: &Operation, feed: &Feed) -> io::Result<()> {
    let mut lines = Lines::default();
    let mut buffer = vec![0_u8; PIPE_BYTES as usize];
    loop {
        // SAFETY: as above. The buffer is not used before `run` returns.
        let (read, is_cancelled) = operation.run(|pipe, overlapped| unsafe {
            ReadFile(
                pipe,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                std::ptr::null_mut(),
                overlapped,
            )
        });
        let read = read.map_err(|code| io::Error::from_raw_os_error(code as i32))?;
        if is_cancelled {
            return Ok(());
        }
        let now = Instant::now();
        lines
            .add(&buffer[..read as usize], |line| feed.take(line, now))
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    }
}

#[cfg(test)]
mod tests;
