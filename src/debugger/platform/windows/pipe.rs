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

use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_INBOUND, ReadFile,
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
const PIPE_BYTES: u32 = 64 * 1024;

/// Read at most this much after a cancellation, so that a program that never stops writing
/// cannot hold up the end. A pipe holds less.
const FINAL_READ: usize = 256 * 1024;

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
    /// nothing; whoever needs to know asks whether it is in the job of the adapter. `None` before
    /// the connection, and if nothing had the number or it could not be looked at.
    pub(in crate::debugger) fn client(&self, stream: Stream) -> Option<&Process> {
        self.sink(stream).client.get()
    }

    /// Takes what is already in the pipes, stops both readers, and closes the pipes. Their names
    /// are free then, and writers that are still connected get an error.
    pub(in crate::debugger) fn finish(self) {
        drop(self);
    }
}

#[derive(Debug)]
struct Sink {
    output: Arc<OutputBuffer>,
    client: Arc<OnceLock<Process>>,
    /// Open as long as this value, also after the last writer is gone, so that nobody else can
    /// take the name.
    _pipe: Arc<OwnedHandle>,
    cancel: Arc<OwnedHandle>,
    reader: Option<JoinHandle<()>>,
}

impl Sink {
    fn create(name: &str, output: Arc<OutputBuffer>) -> io::Result<Self> {
        let pipe = create_pipe(name).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("the pipe {name} cannot be created: {error}"),
            )
        })?;
        let pipe = Arc::new(pipe);
        let cancel = Arc::new(event()?);
        let client = Arc::new(OnceLock::new());
        let reader = {
            let operation = Operation {
                pipe: Arc::clone(&pipe),
                cancel: Arc::clone(&cancel),
                done: event()?,
            };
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

impl Drop for Sink {
    fn drop(&mut self) {
        // SAFETY: plain system call on an open handle.
        unsafe { SetEvent(self.cancel.as_raw_handle()) };
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.output.set_state(StreamState::Cancelled);
    }
}

/// Creates a pipe that only the current user can open, that takes one writer of this computer, and
/// that did not exist before.
fn create_pipe(name: &str) -> io::Result<OwnedHandle> {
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
            PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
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
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: plain system call without a name or a descriptor.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call returns an owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

/// Runs one operation on the pipe after the other.
struct Operation {
    pipe: Arc<OwnedHandle>,
    cancel: Arc<OwnedHandle>,
    done: OwnedHandle,
}

impl Operation {
    /// Waits for a writer, and copies everything that it writes to `output`. Returns at the end of
    /// the writers, or after a cancellation.
    fn read_all(&self, output: &OutputBuffer, client: &OnceLock<Process>) -> io::Result<()> {
        // SAFETY: an open pipe, and an operation that `run` waits for.
        let (connected, is_cancelled) =
            self.run(|pipe, overlapped| unsafe { ConnectNamedPipe(pipe, overlapped) });
        match connected {
            // The last one: a writer came and went before this call. What it wrote is still there.
            Ok(_) | Err(ERROR_PIPE_CONNECTED | ERROR_NO_DATA) => {}
            Err(ERROR_OPERATION_ABORTED) if is_cancelled => return Ok(()),
            Err(code) => return Err(error(code)),
        }
        // Before the state, so that nobody sees a writer without it.
        if let Some(process) = self.client() {
            let _ = client.set(process);
        }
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
    fn run(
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
        if waited != WAIT_OBJECT_0 + 1 {
            // Also if the wait failed. This does nothing if the operation is over.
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
mod tests;
