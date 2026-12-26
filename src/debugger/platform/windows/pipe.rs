//! One named pipe per output stream and generation, and the threads that read them.
//!
//! The editor fixes the names when the session starts, so every generation has the same two. What
//! keeps generations apart:
//!
//! - Each pipe is a new one, made under the condition that no other one has its name, and it takes
//!   one writer in its life. A writer that is connected stays with its pipe, also after the pipe is
//!   closed: it gets an error, and never reaches the next one.
//! - **A process that opens the name late gets whatever pipe has it then.** So the owner closes the
//!   pipes of a generation ([`Sinks::finish`]), then confirms that the processes of its job have
//!   ended, and only then makes the next ones. The other order would let an old program write into
//!   a new generation. [`Sinks::client`] tells who it is, in case somebody else is faster.
//!
//! What this relies on (measured in DBG1-WC-2): a read tells the end of the writers from a writer
//! that has written nothing, and whatever they wrote before the end can still be read after it.
//!
//! **A reader is never waited for without a limit** (DBG1_WC3_DESIGN.md 10.2). It cancels its
//! operation and then waits until the system is done with it, since until then the system may still
//! write into its buffer and its `OVERLAPPED`. If the cancellation does not take, that wait does not
//! end before the writer writes or goes. Then [`Sinks::finish_within`] leaves the reader to it: the
//! reader still owns the pipe, the buffer, and the operation, and lets go of them only once the
//! operation is over. Its pipe keeps its name meanwhile, but what keeps the next generation from
//! starting is the answer [`Finished::Detached`], not that the name is taken.

use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    PIPE_ACCESS_INBOUND, ReadFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects,
};
use windows_sys::core::BOOL;

use super::access;
use super::process::Process;
use crate::debugger::output::{GenerationOutput, OutputBuffer, StreamState};
use crate::debugger::types::{SessionId, Stream};

/// What a pipe holds for a writer that is faster than its reader.
pub(super) const PIPE_BYTES: u32 = 64 * 1024;

/// Read at most this much after a cancellation, so that a program that never stops writing
/// cannot hold up the end. A pipe holds less.
const FINAL_READ: usize = 256 * 1024;

/// How long the end of a generation waits for its readers, at most (DBG1_WC3_DESIGN.md 10.2). Also
/// what dropping [`Sinks`] waits.
pub(in crate::debugger) const FINISH_LIMIT: Duration = Duration::from_secs(1);

/// How often a reader that was told to stop is looked at.
const STOP_POLL: Duration = Duration::from_millis(1);

/// The name that a program opens as one of its streams, in every generation of the session.
pub(in crate::debugger) fn pipe_name(session: &SessionId, stream: Stream) -> String {
    let stream = match stream {
        Stream::Stdout => "out",
        Stream::Stderr => "err",
    };
    format!(r"\\.\pipe\atc-debugger-{session}-{stream}")
}

/// The readers of both streams of one generation.
#[derive(Debug)]
pub(in crate::debugger) struct Sinks {
    stdout: Sink,
    stderr: Sink,
}

impl Sinks {
    /// Creates two new pipes and starts to read them. Names that are in use are refused, so the
    /// pipes of the generation before have to be closed.
    pub(in crate::debugger) fn create(
        session: &SessionId,
        output: &GenerationOutput,
    ) -> io::Result<Self> {
        let open = |stream| {
            Sink::create(
                &pipe_name(session, stream),
                Arc::clone(output.stream(stream)),
            )
        };
        Ok(Self {
            stdout: open(Stream::Stdout)?,
            stderr: open(Stream::Stderr)?,
        })
    }

    fn sink(&self, stream: Stream) -> &Sink {
        match stream {
            Stream::Stdout => &self.stdout,
            Stream::Stderr => &self.stderr,
        }
    }

    /// Whether the readers of both streams have seen a writer connect and have not seen the end of
    /// the writers yet. An end that came a moment ago may not be seen yet, and one after this call
    /// is not. Unlike on macOS, a stream whose end was seen does not count: a debugger that can
    /// open only one of them closes it and starts the program without any.
    pub(in crate::debugger) fn connected(&self) -> bool {
        [&self.stdout, &self.stderr]
            .iter()
            .all(|sink| sink.output.state() == StreamState::Connected)
    }

    /// The process that opened a stream: the debugger, not the program, which inherits it. It is
    /// looked up by the number that the system gives right after the connection, so it can be one
    /// that has ended since, or another process that got that number in between. Alone it proves
    /// nothing; whoever needs to know asks whether it is in the job of the adapter, and whether it
    /// started before [`Sinks::connected_at`]. `None` before the connection, and if nothing had the
    /// number or it could not be looked at.
    pub(in crate::debugger) fn client(&self, stream: Stream) -> Option<&Process> {
        self.sink(stream).client.get()?.process.as_ref()
    }

    /// When the reader of a stream saw its writer connect, by the clock of the system, which
    /// also gives the start times of processes. The writer started before that. `None` before the
    /// connection.
    pub(in crate::debugger) fn connected_at(&self, stream: Stream) -> Option<SystemTime> {
        Some(self.sink(stream).client.get()?.at)
    }

    /// Takes what is already in the pipes, stops both readers, and closes the pipes, waiting at most
    /// for `limit`. If both readers stopped, the names are free, and writers that are still
    /// connected get an error. Otherwise see [`Finished::Detached`].
    pub(in crate::debugger) fn finish_within(mut self, limit: Duration) -> Finished {
        let deadline = Instant::now() + limit;
        // Both at once, so that a slow one does not take the time of the other.
        self.stdout.cancel();
        self.stderr.cancel();
        let mut lingering = Lingering {
            streams: Vec::new(),
            readers: Vec::new(),
        };
        for (stream, sink) in [
            (Stream::Stdout, &mut self.stdout),
            (Stream::Stderr, &mut self.stderr),
        ] {
            if let Some(reader) = sink.stop_by(deadline) {
                lingering.streams.push(stream);
                lingering.readers.push(reader);
            }
        }
        if lingering.streams.is_empty() {
            Finished::Complete
        } else {
            Finished::Detached(lingering)
        }
    }
}

/// What became of the readers of a generation when its output was finished.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) enum Finished {
    /// Both readers have stopped and their pipes are closed: the output is taken completely, and
    /// the names are free.
    Complete,
    /// A reader did not stop in time: its cancellation did not take. It goes on by itself until the
    /// system is done with its operation, and it owns everything that operation uses until then, so
    /// nothing is freed early. Its pipe keeps the name meanwhile. The output of the generation is
    /// **not** taken completely, and no next generation may start on it (DBG1_WC3_DESIGN.md 0.1).
    Detached(Lingering),
}

impl Finished {
    pub(in crate::debugger) fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }
}

/// Readers that were left to stop by themselves.
#[derive(Debug)]
pub(in crate::debugger) struct Lingering {
    streams: Vec<Stream>,
    /// Never joined: dropping these lets the threads go on.
    readers: Vec<JoinHandle<()>>,
}

impl Lingering {
    /// The streams whose readers did not stop.
    pub(in crate::debugger) fn streams(&self) -> &[Stream] {
        &self.streams
    }

    /// Whether all of them have stopped since. Their output is still incomplete.
    pub(in crate::debugger) fn have_stopped(&self) -> bool {
        self.readers.iter().all(JoinHandle::is_finished)
    }

    /// What finishing leaves when the readers of `streams` did not stop, for tests of what depends
    /// on it.
    #[cfg(test)]
    pub(in crate::debugger) fn without_readers(streams: Vec<Stream>) -> Self {
        Self {
            streams,
            readers: Vec::new(),
        }
    }
}

/// Who connected to a pipe, and when that was seen.
#[derive(Debug)]
pub(super) struct Client {
    pub(super) process: Option<Process>,
    pub(super) at: SystemTime,
}

#[derive(Debug)]
struct Sink {
    output: Arc<OutputBuffer>,
    client: Arc<OnceLock<Client>>,
    /// Open as long as this value, also after the last writer is gone, so that nobody else can
    /// take the name.
    _pipe: Arc<OwnedHandle>,
    cancel: Arc<OwnedHandle>,
    reader: Option<JoinHandle<()>>,
}

impl Sink {
    fn create(name: &str, output: Arc<OutputBuffer>) -> io::Result<Self> {
        let cancel = Arc::new(event()?);
        let operation = Operation::on_new_pipe(name, PIPE_ACCESS_INBOUND, Arc::clone(&cancel))?;
        let pipe = Arc::clone(&operation.pipe);
        let client = Arc::new(OnceLock::new());
        let reader = {
            let (output, client) = (Arc::clone(&output), Arc::clone(&client));
            std::thread::Builder::new()
                .name("debugger-output".into())
                .spawn(move || {
                    let _ = operation.read_all(&output, &client);
                    // Neither does anything after an end. Otherwise nobody reads any more, and a
                    // writer must not wait for that.
                    output.set_state(StreamState::Cancelled);
                    // SAFETY: plain system call on an open handle.
                    unsafe { DisconnectNamedPipe(operation.pipe.as_raw_handle()) };
                })?
        };
        Ok(Self {
            output,
            client,
            _pipe: pipe,
            cancel,
            reader: Some(reader),
        })
    }
}

impl Sink {
    /// Tells the reader to stop.
    fn cancel(&self) {
        // SAFETY: plain system call on an open handle.
        unsafe { SetEvent(self.cancel.as_raw_handle()) };
    }

    /// Waits until the reader has stopped, but not beyond `deadline`. Returns the reader if it has
    /// not: it is left to stop by itself. Either way nothing is read for the output any more.
    fn stop_by(&mut self, deadline: Instant) -> Option<JoinHandle<()>> {
        let reader = self.reader.take()?;
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(STOP_POLL.min(deadline.saturating_duration_since(Instant::now())));
        }
        self.output.set_state(StreamState::Cancelled);
        if reader.is_finished() {
            let _ = reader.join();
            None
        } else {
            Some(reader)
        }
    }
}

impl Drop for Sink {
    /// Like [`Sinks::finish_within`] with [`FINISH_LIMIT`], for a sink that was not finished.
    fn drop(&mut self) {
        self.cancel();
        drop(self.stop_by(Instant::now() + FINISH_LIMIT));
        self.output.set_state(StreamState::Cancelled);
    }
}

/// Creates a pipe that only the current user can open, that takes one process of this computer at its
/// other end, and that did not exist before. `access` is what this end does with it.
fn create_pipe(name: &str, access: FILE_FLAGS_AND_ATTRIBUTES) -> io::Result<OwnedHandle> {
    let descriptor = access::only_this_user()?;
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.as_ptr().cast_mut().cast(),
        bInheritHandle: 0,
    };
    let name = name.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: valid inputs that live during the call.
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            access | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            PIPE_BYTES,
            PIPE_BYTES,
            0,
            &security,
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call returns an owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(pipe) })
}

/// An event that stays set.
pub(super) fn event() -> io::Result<OwnedHandle> {
    // SAFETY: plain system call without a name or a descriptor.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call returns an owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

/// Runs one operation on the pipe after the other. The thread of the pipe owns this, and with it
/// everything that an operation of the system may still use.
pub(super) struct Operation {
    pipe: Arc<OwnedHandle>,
    cancel: Arc<OwnedHandle>,
    done: OwnedHandle,
    /// Cancellations do not take, as if `CancelIoEx` failed.
    #[cfg(test)]
    cancel_fails: bool,
    /// What the reader observes of its writer in place of what it saw.
    #[cfg(test)]
    observed: Option<tests::Observed>,
}

impl Operation {
    /// Makes the pipe `name` ([`create_pipe`]). Whoever sets `cancel` ends every operation on it.
    pub(super) fn on_new_pipe(
        name: &str,
        access: FILE_FLAGS_AND_ATTRIBUTES,
        cancel: Arc<OwnedHandle>,
    ) -> io::Result<Self> {
        let pipe = create_pipe(name, access).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("the pipe {name} cannot be created: {error}"),
            )
        })?;
        Ok(Self {
            pipe: Arc::new(pipe),
            cancel,
            done: event()?,
            #[cfg(test)]
            cancel_fails: tests::CANCEL_FAILS.get(),
            #[cfg(test)]
            observed: tests::observed(name),
        })
    }

    /// Waits until a process opens the other end, and records it. `false` after a cancellation.
    pub(super) fn connect(&self, client: &OnceLock<Client>) -> io::Result<bool> {
        // SAFETY: an open pipe, and an operation that `run` waits for.
        let (connected, is_cancelled) =
            self.run(|pipe, overlapped| unsafe { ConnectNamedPipe(pipe, overlapped) });
        match connected {
            // The last one: a writer came and went before this call. What it wrote is still there.
            Ok(_) | Err(ERROR_PIPE_CONNECTED | ERROR_NO_DATA) => {}
            Err(ERROR_OPERATION_ABORTED) if is_cancelled => return Ok(false),
            Err(code) => return Err(error(code)),
        }
        // Before the process is looked up. The writer started before this, so a process that has
        // its number and started later is another one.
        let at = SystemTime::now();
        let process = self.client();
        #[cfg(test)]
        let (process, at) = tests::as_observed(self.observed, process, at);
        let _ = client.set(Client { process, at });
        Ok(true)
    }

    /// Waits for a writer, and copies everything that it writes to `output`. Returns at the end of
    /// the writers, or after a cancellation.
    fn read_all(&self, output: &OutputBuffer, client: &OnceLock<Client>) -> io::Result<()> {
        if !self.connect(client)? {
            return Ok(());
        }
        // After the client, so that nobody sees a writer without it.
        output.set_state(StreamState::Connected);

        let mut buffer = vec![0_u8; PIPE_BYTES as usize];
        let mut left = FINAL_READ;
        loop {
            // SAFETY: as above. The buffer is not used before `run` returns.
            let (read, is_cancelled) = self.run(|pipe, overlapped| unsafe {
                ReadFile(
                    pipe,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    std::ptr::null_mut(),
                    overlapped,
                )
            });
            match read {
                Ok(count) => {
                    output.append(&buffer[..count as usize]);
                    if is_cancelled {
                        left = left.saturating_sub(count as usize);
                        if left == 0 || count == 0 {
                            return Ok(());
                        }
                    }
                }
                Err(ERROR_BROKEN_PIPE) => {
                    output.set_state(StreamState::Ended);
                    return Ok(());
                }
                // Nothing was left in the pipe.
                Err(ERROR_OPERATION_ABORTED) if is_cancelled => return Ok(()),
                Err(code) => return Err(error(code)),
            }
        }
    }

    /// Starts an operation and waits until it is over, or cancels it. Returns how many bytes it
    /// moved or why it failed, and whether the reader is cancelled. An operation for which nothing
    /// has to be waited for succeeds also then.
    pub(super) fn run(
        &self,
        start: impl FnOnce(*mut std::ffi::c_void, *mut OVERLAPPED) -> BOOL,
    ) -> (Result<u32, u32>, bool) {
        let pipe = self.pipe.as_raw_handle();
        let mut overlapped = OVERLAPPED {
            hEvent: self.done.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        let overlapped = &raw mut overlapped;
        if start(pipe, overlapped) == 0 {
            let code = last_error();
            if code != ERROR_IO_PENDING {
                return (Err(code), false);
            }
        }
        // The first one that is set counts, so a writer that never stops cannot hide this.
        let events = [self.cancel.as_raw_handle(), self.done.as_raw_handle()];
        // SAFETY: two open handles.
        let waited = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) };
        if waited != WAIT_OBJECT_0 + 1 && !self.cancel_fails() {
            // Also if the wait failed. This does nothing if the operation is over. If it fails, the
            // operation goes on, and so does the wait below: nothing that it uses is freed before it
            // is over. Whoever waits for this reader does not wait beyond its own limit.
            // SAFETY: an open pipe and the operation that was started on it.
            unsafe { CancelIoEx(pipe, overlapped) };
        }
        let mut count = 0;
        // Until this returns, the system can use the structure and the buffer.
        // SAFETY: as above, and a valid output.
        let result = if unsafe { GetOverlappedResult(pipe, overlapped, &mut count, 1) } == 0 {
            Err(last_error())
        } else {
            Ok(count)
        };
        (result, waited != WAIT_OBJECT_0 + 1)
    }

    #[cfg(not(test))]
    fn cancel_fails(&self) -> bool {
        false
    }

    #[cfg(test)]
    fn cancel_fails(&self) -> bool {
        self.cancel_fails
    }

    fn client(&self) -> Option<Process> {
        let mut number = 0;
        // SAFETY: an open pipe and a valid output.
        if unsafe { GetNamedPipeClientProcessId(self.pipe.as_raw_handle(), &mut number) } == 0 {
            return None;
        }
        Process::with_number(i32::try_from(number).ok()?)
            .ok()
            .flatten()
    }
}

fn last_error() -> u32 {
    // SAFETY: plain system call.
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

fn error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

#[cfg(test)]
pub(in crate::debugger) mod tests;
