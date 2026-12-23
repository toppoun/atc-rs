//! One FIFO per output stream and generation, and the threads that read them.
//!
//! What this relies on (measured in DBG0-M): opening a FIFO for reading without blocking
//! succeeds before there is a writer, and `read` then returns 0. Once a writer is
//! connected and has written nothing, `read` fails with `EAGAIN`. `select` reports the end
//! of a FIFO; `poll` and kqueue do not.

use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use super::check;
use crate::child_process;
use crate::debugger::bridge::{FileReference, stream_name};
use crate::debugger::output::{GenerationOutput, OutputBuffer, StreamState};
use crate::debugger::store::PrivateDir;
use crate::debugger::types::{ExecutionGeneration, Stream};

/// How often a FIFO without a writer is looked at.
const CONNECTION_PROBE: Duration = Duration::from_millis(10);

/// Read at most this much after a cancellation, so that a program that never stops writing
/// cannot hold up the end. A FIFO holds far less.
const FINAL_READ: usize = 256 * 1024;

/// The readers of both streams of one generation.
#[derive(Debug)]
pub(in crate::debugger) struct Sinks {
    stdout: Sink,
    stderr: Sink,
}

impl Sinks {
    /// Creates two new FIFOs and starts to read them. Existing names are refused.
    pub(in crate::debugger) fn create(
        directory: &PrivateDir,
        generation: ExecutionGeneration,
        output: &GenerationOutput,
    ) -> io::Result<Self> {
        let open = |stream| {
            Sink::create(
                &directory.file(&stream_name(generation, stream)),
                Arc::clone(output.stream(stream)),
            )
        };
        Ok(Self {
            stdout: open(Stream::Stdout)?,
            stderr: open(Stream::Stderr)?,
        })
    }

    pub(in crate::debugger) fn reference(&self, stream: Stream) -> FileReference {
        match stream {
            Stream::Stdout => self.stdout.reference.clone(),
            Stream::Stderr => self.stderr.reference.clone(),
        }
    }

    /// Whether both streams have, or had, a writer.
    pub(in crate::debugger) fn connected(&self) -> bool {
        [&self.stdout, &self.stderr].iter().all(|sink| {
            matches!(
                sink.output.state(),
                StreamState::Connected | StreamState::Ended
            )
        })
    }

    /// Removes the names. Connected writers and the readers are not affected; nobody can
    /// connect any more.
    pub(in crate::debugger) fn unlink(&self) {
        self.stdout.unlink();
        self.stderr.unlink();
    }

    /// Takes what is already in the FIFOs, stops both readers, and closes them.
    pub(in crate::debugger) fn finish(self) {
        drop(self);
    }
}

#[derive(Debug)]
struct Sink {
    reference: FileReference,
    output: Arc<OutputBuffer>,
    /// Closing this end cancels the reader.
    cancel: Option<OwnedFd>,
    reader: Option<JoinHandle<()>>,
}

impl Sink {
    fn create(path: &Path, output: Arc<OutputBuffer>) -> io::Result<Self> {
        let (file, reference) = create_fifo(path)?;
        let spawned = cancel_pipe().and_then(|(receiver, sender)| {
            selectable(file.as_raw_fd())?;
            selectable(receiver.as_raw_fd())?;
            let buffer = Arc::clone(&output);
            let reader = std::thread::Builder::new()
                .name("debugger-output".into())
                .spawn(move || read(file, &receiver, &buffer))?;
            Ok((sender, reader))
        });
        match spawned {
            Ok((sender, reader)) => Ok(Self {
                reference,
                output,
                cancel: Some(sender),
                reader: Some(reader),
            }),
            Err(error) => {
                let _ = fs::remove_file(path);
                Err(error)
            }
        }
    }

    fn unlink(&self) {
        let _ = fs::remove_file(&self.reference.path);
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        drop(self.cancel.take());
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.output.set_state(StreamState::Cancelled);
        self.unlink();
    }
}

/// Creates a FIFO that did not exist and opens exactly that FIFO.
fn create_fifo(path: &Path) -> io::Result<(File, FileReference)> {
    let name = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    // SAFETY: `name` is NUL-terminated.
    check(unsafe { libc::mkfifo(name.as_ptr(), 0o600) })?;
    let opened = (|| {
        let created = fs::symlink_metadata(path)?;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)?;
        let metadata = file.metadata()?;
        let same = metadata.dev() == created.dev() && metadata.ino() == created.ino();
        if !same || !metadata.file_type().is_fifo() || metadata.mode() & 0o777 != 0o600 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("not the private FIFO that was created: {}", path.display()),
            ));
        }
        Ok((file, metadata))
    })();
    match opened {
        Ok((file, metadata)) => Ok((
            file,
            FileReference {
                path: PathBuf::from(path),
                device: metadata.dev(),
                inode: metadata.ino(),
            },
        )),
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(error)
        }
    }
}

/// Closing the second end ends what waits for the first. No child of this process inherits either.
fn cancel_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let _alone = child_process::starting_nothing();
    let mut ends = [0; 2];
    // SAFETY: `ends` has room for both descriptors, which nothing else owns afterwards.
    let (receiver, sender) = unsafe {
        check(libc::pipe(ends.as_mut_ptr()))?;
        (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
    };
    for end in [&receiver, &sender] {
        // SAFETY: plain system call on an open descriptor.
        check(unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    }
    Ok((receiver, sender))
}

/// `select` only handles descriptors below a fixed number.
fn selectable(descriptor: RawFd) -> io::Result<()> {
    if usize::try_from(descriptor).is_ok_and(|descriptor| descriptor < libc::FD_SETSIZE) {
        Ok(())
    } else {
        Err(io::Error::other("too many open files to read the output"))
    }
}

enum Read {
    /// Nothing more for now; a writer is connected.
    Pending,
    /// No writer is connected.
    NoWriter,
    /// Stopped at the requested amount.
    More,
}

fn read(mut file: File, cancel: &OwnedFd, output: &OutputBuffer) {
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut connected = false;
    loop {
        let cancelled = if connected {
            wait_readable(Some(file.as_raw_fd()), cancel.as_raw_fd(), None)
        } else {
            wait_readable(None, cancel.as_raw_fd(), Some(CONNECTION_PROBE))
        };
        let Ok(cancelled) = cancelled else {
            return;
        };
        let limit = if cancelled { FINAL_READ } else { usize::MAX };
        let Ok((read, any)) = take(&mut file, &mut buffer, output, limit, cancel) else {
            return;
        };
        match read {
            Read::Pending | Read::More if !connected => {
                connected = true;
                output.set_state(StreamState::Connected);
            }
            Read::NoWriter if connected || any => {
                output.set_state(StreamState::Connected);
                output.set_state(StreamState::Ended);
                return;
            }
            _ => {}
        }
        if cancelled {
            return;
        }
    }
}

/// Copies available bytes to `output` until the FIFO is empty, `limit` is reached, or a
/// cancellation arrives. Also returns whether there were any.
fn take(
    file: &mut File,
    buffer: &mut [u8],
    output: &OutputBuffer,
    limit: usize,
    cancel: &OwnedFd,
) -> io::Result<(Read, bool)> {
    let mut total = 0_usize;
    loop {
        match file.read(buffer) {
            Ok(0) => return Ok((Read::NoWriter, total > 0)),
            Ok(count) => {
                output.append(&buffer[..count]);
                total = total.saturating_add(count);
                let interrupted = limit == usize::MAX
                    && wait_readable(None, cancel.as_raw_fd(), Some(Duration::ZERO))?;
                if total >= limit || interrupted {
                    return Ok((Read::More, true));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Ok((Read::Pending, total > 0));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Waits until `data` or `cancel` can be read. Returns whether the reader was cancelled.
fn wait_readable(
    data: Option<RawFd>,
    cancel: RawFd,
    timeout: Option<Duration>,
) -> io::Result<bool> {
    loop {
        // SAFETY: the set is zeroed before use and both descriptors are below FD_SETSIZE.
        let (result, cancelled) = unsafe {
            let mut set: libc::fd_set = std::mem::zeroed();
            libc::FD_ZERO(&raw mut set);
            libc::FD_SET(cancel, &raw mut set);
            if let Some(data) = data {
                libc::FD_SET(data, &raw mut set);
            }
            let mut limit = timeout.map(|timeout| libc::timeval {
                tv_sec: timeout.as_secs() as libc::time_t,
                tv_usec: timeout.subsec_micros() as libc::suseconds_t,
            });
            let result = check(libc::select(
                cancel.max(data.unwrap_or(0)) + 1,
                &raw mut set,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                limit
                    .as_mut()
                    .map_or(std::ptr::null_mut(), std::ptr::from_mut),
            ));
            (result, libc::FD_ISSET(cancel, &raw const set))
        };
        match result {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
            Ok(count) => return Ok(count > 0 && cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::store::Store;
    use std::io::Write as _;
    use std::time::Instant;

    const FIRST: ExecutionGeneration = ExecutionGeneration::FIRST;

    struct Fixture {
        _temp: tempfile::TempDir,
        directory: PrivateDir,
        output: GenerationOutput,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let store = Store::open_at(temp.path(), &["atc", "デバッグ"]).unwrap();
            Self {
                directory: store.root.create_child("io").unwrap(),
                _temp: temp,
                output: GenerationOutput::new(),
            }
        }

        fn sinks(&self) -> Sinks {
            Sinks::create(&self.directory, FIRST, &self.output).unwrap()
        }

        fn writer(&self, sinks: &Sinks, stream: Stream) -> File {
            OpenOptions::new()
                .write(true)
                .open(sinks.reference(stream).path)
                .unwrap()
        }

        fn wait_for(&self, stream: Stream, done: impl Fn(StreamState, usize) -> bool) {
            let started = Instant::now();
            loop {
                let chunk = self.output.stream(stream).read_from(0, usize::MAX);
                if done(chunk.state, chunk.bytes.len()) {
                    return;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "{stream:?} {chunk:?}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn text(&self, stream: Stream) -> String {
            let chunk = self.output.stream(stream).read_from(0, usize::MAX);
            String::from_utf8(chunk.bytes).unwrap()
        }
    }

    #[test]
    fn streams_are_separate_and_visible_before_the_writer_ends() {
        let fixture = Fixture::new();
        let sinks = fixture.sinks();
        assert!(!sinks.connected());
        let mut stdout = fixture.writer(&sinks, Stream::Stdout);
        fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Connected);
        // One connected stream is not enough.
        assert!(!sinks.connected());
        let mut stderr = fixture.writer(&sinks, Stream::Stderr);
        fixture.wait_for(Stream::Stderr, |state, _| state == StreamState::Connected);
        assert!(sinks.connected());
        sinks.unlink();
        assert!(fixture.directory.names().unwrap().is_empty());

        stdout.write_all(b"out\n").unwrap();
        stderr.write_all(b"err\n").unwrap();
        fixture.wait_for(Stream::Stdout, |_, length| length == 4);
        fixture.wait_for(Stream::Stderr, |_, length| length == 4);
        assert_eq!(fixture.text(Stream::Stdout), "out\n");
        assert_eq!(fixture.text(Stream::Stderr), "err\n");

        drop(stdout);
        fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Ended);
        assert_eq!(
            fixture.output.stream(Stream::Stderr).state(),
            StreamState::Connected
        );
        sinks.finish();
        assert_eq!(
            fixture.output.stream(Stream::Stderr).state(),
            StreamState::Cancelled
        );
    }

    #[test]
    fn a_missing_writer_is_not_an_end_and_can_be_cancelled() {
        let fixture = Fixture::new();
        let sinks = fixture.sinks();
        std::thread::sleep(CONNECTION_PROBE * 3);
        assert_eq!(
            fixture.output.stream(Stream::Stdout).state(),
            StreamState::Waiting
        );
        let started = Instant::now();
        sinks.finish();
        assert!(started.elapsed() < Duration::from_secs(2));
        for stream in [Stream::Stdout, Stream::Stderr] {
            assert_eq!(
                fixture.output.stream(stream).state(),
                StreamState::Cancelled
            );
        }
        assert!(fixture.directory.names().unwrap().is_empty());
    }

    #[test]
    fn reads_on_after_the_limit_and_takes_what_is_left_when_cancelled() {
        const MIB: usize = 1024 * 1024;
        let fixture = Fixture::new();
        let sinks = fixture.sinks();
        let mut stdout = fixture.writer(&sinks, Stream::Stdout);
        let _stderr = fixture.writer(&sinks, Stream::Stderr);
        let block = vec![b'x'; MIB];
        // Blocks forever if the reader stops at the limit.
        for _ in 0..12 {
            stdout.write_all(&block).unwrap();
        }
        sinks.finish();
        let chunk = fixture.output.stream(Stream::Stdout).read_from(0, 0);
        assert_eq!(chunk.dropped, 4 * MIB as u64);
        assert_eq!(
            fixture
                .output
                .stream(Stream::Stdout)
                .read_from(8 * MIB, 1)
                .next,
            8 * MIB
        );
        // The reading end is closed: a program that still writes is told.
        assert_eq!(
            stdout.write_all(b"x").unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn a_program_that_never_stops_writing_cannot_hold_up_the_end() {
        let fixture = Fixture::new();
        let sinks = fixture.sinks();
        let mut stdout = fixture.writer(&sinks, Stream::Stdout);
        let writer = std::thread::spawn(move || {
            let block = [b'x'; 4096];
            while stdout.write_all(&block).is_ok() {}
        });
        fixture.wait_for(Stream::Stdout, |_, length| length > 1_000_000);
        let started = Instant::now();
        sinks.finish();
        assert!(started.elapsed() < Duration::from_secs(5));
        writer.join().unwrap();
    }

    /// A child that runs on and had inherited the sending end would keep the pipe open.
    ///
    /// It runs in a process of its own: the other tests here start children that run on without
    /// [`child_process::spawn`], and those could inherit a pipe of this one.
    #[test]
    fn a_child_that_starts_meanwhile_inherits_no_cancel_pipe() {
        use std::process::{Child, Command, Stdio};
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Ended by the test that started it.
        struct Running(Child);
        impl Drop for Running {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        const ALONE: &str = "ATC_TEST_ALONE";
        const NAME: &str = "a_child_that_starts_meanwhile_inherits_no_cancel_pipe";
        if std::env::var_os(ALONE).is_none() {
            let module = module_path!().split_once("::").unwrap().1;
            let output = Command::new(std::env::current_exe().unwrap())
                .args([&format!("{module}::{NAME}"), "--exact", "--nocapture"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let told = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && told.contains("1 passed"),
                "{output:?}"
            );
            return;
        }

        const STARTERS: usize = 4;
        const CHILDREN: usize = 25;
        let limit = Duration::from_secs(5);
        let done = AtomicUsize::new(0);
        let fixture = Fixture::new();
        std::thread::scope(|scope| {
            let starters = (0..STARTERS)
                .map(|_| {
                    scope.spawn(|| {
                        let children = (0..CHILDREN)
                            .map(|_| {
                                let mut command = Command::new("/bin/sleep");
                                command
                                    .arg("60")
                                    .stdin(Stdio::null())
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null());
                                child_process::spawn(&mut command).map(Running)
                            })
                            .collect::<Vec<_>>();
                        done.fetch_add(1, Ordering::SeqCst);
                        children
                    })
                })
                .collect::<Vec<_>>();
            let mut pipes = 0;
            let mut late = None;
            while late.is_none() && done.load(Ordering::SeqCst) < STARTERS {
                let (receiver, sender) = cancel_pipe().unwrap();
                drop(sender);
                pipes += 1;
                // A child that is just being started closes its copy when its program starts.
                if !wait_readable(None, receiver.as_raw_fd(), Some(limit)).unwrap() {
                    late = Some(format!("pipe {pipes} stayed open"));
                }
                let started = Instant::now();
                fixture.sinks().finish();
                if started.elapsed() >= limit {
                    late = Some(format!("the readers after pipe {pipes} did not end"));
                }
            }
            // Every child runs until here.
            let children = starters
                .into_iter()
                .flat_map(|starter| starter.join().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(late, None);
            assert!(pipes > 0);
            assert_eq!(children.len(), STARTERS * CHILDREN);
            assert!(children.iter().all(Result::is_ok), "a child did not start");
        });
    }

    #[test]
    fn existing_names_are_refused_and_left_alone() {
        let fixture = Fixture::new();
        fixture.directory.create_file("1.err", b"keep").unwrap();
        let error = Sinks::create(&fixture.directory, FIRST, &fixture.output).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        // The first stream that was created for the refused pair is removed again.
        assert_eq!(fixture.directory.names().unwrap(), ["1.err"]);
        assert_eq!(fs::read(fixture.directory.file("1.err")).unwrap(), b"keep");
    }
}
