use super::*;
use crate::debugger::platform::windows::job::Ending;
use crate::debugger::platform::windows::job::tests::{alone, new_job};
use crate::debugger::platform::windows::test_support::{
    Helper, Member, idle_program, quiet, wait_until,
};
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::process::Command;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, GetHandleInformation,
    HANDLE_FLAG_INHERIT,
};
use windows_sys::Win32::System::Pipes::PIPE_UNLIMITED_INSTANCES;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

const LIMIT: Duration = Duration::from_secs(30);
const NAME: &str = "ATC_TEST_PIPE";
const BOTH: [Stream; 2] = [Stream::Stdout, Stream::Stderr];

thread_local! {
    /// The readers that this thread makes cannot cancel their operations, as if `CancelIoEx` had
    /// failed for them.
    pub(super) static CANCEL_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a test makes the reader of a pipe observe of its writer, in place of what it saw (M20 of
/// DBG1_WC3_DESIGN.md 21.7.2). Numbers of processes are not reused on purpose.
#[derive(Debug, Clone, Copy)]
pub(in crate::debugger) enum Observed {
    /// The connection is seen this much earlier than it came, so the process that the system names
    /// for it started after it, as one that took the number of the writer in between would have.
    Earlier(Duration),
    /// The process that opened the pipe cannot be told, as when it could not be looked at.
    Unknown,
}

/// For the next reader of a pipe with a given name, made on any thread.
static OBSERVED: std::sync::Mutex<Vec<(String, Observed)>> = std::sync::Mutex::new(Vec::new());

/// Makes the next reader of the pipe `name` observe its writer as `observed`.
pub(in crate::debugger) fn observe(name: String, observed: Observed) {
    OBSERVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((name, observed));
}

/// What a reader of the pipe `name` is to observe, once.
pub(super) fn observed(name: &str) -> Option<Observed> {
    let mut all = OBSERVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let index = all.iter().position(|(known, _)| known == name)?;
    Some(all.remove(index).1)
}

/// The writer as a reader records it with `observed`.
pub(super) fn as_observed(
    observed: Option<Observed>,
    process: Option<Process>,
    at: SystemTime,
) -> (Option<Process>, SystemTime) {
    match observed {
        None => (process, at),
        Some(Observed::Earlier(by)) => (process, at - by),
        Some(Observed::Unknown) => (None, at),
    }
}

/// Finishes as the end of a generation does, and expects both readers to stop.
#[track_caller]
fn finish(sinks: Sinks) {
    assert!(sinks.finish_within(FINISH_LIMIT).is_complete());
}

struct Fixture {
    session: SessionId,
    output: GenerationOutput,
}

impl Fixture {
    fn new() -> Self {
        Self {
            session: SessionId::random().unwrap(),
            output: GenerationOutput::new(),
        }
    }

    /// The next generation: the same names, and buffers of its own.
    fn next(&self) -> Self {
        Self {
            session: self.session.clone(),
            output: GenerationOutput::new(),
        }
    }

    fn sinks(&self) -> Sinks {
        Sinks::create(&self.session, &self.output).unwrap()
    }

    fn open(&self, stream: Stream) -> io::Result<File> {
        open(&pipe_name(&self.session, stream))
    }

    fn state(&self, stream: Stream) -> StreamState {
        self.output.stream(stream).state()
    }

    fn wait_for(&self, stream: Stream, done: impl Fn(StreamState, usize) -> bool) {
        let started = Instant::now();
        loop {
            let chunk = self.output.stream(stream).read_from(0, usize::MAX);
            if done(chunk.state, chunk.bytes.len()) {
                return;
            }
            assert!(started.elapsed() < LIMIT, "{stream:?} {:?}", chunk.state);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn text(&self, stream: Stream) -> String {
        let chunk = self.output.stream(stream).read_from(0, usize::MAX);
        String::from_utf8(chunk.bytes).unwrap()
    }
}

fn open(name: &str) -> io::Result<File> {
    OpenOptions::new().write(true).open(name)
}

fn code(result: io::Result<File>) -> Option<u32> {
    let code = result.unwrap_err().raw_os_error()?;
    u32::try_from(code).ok()
}

fn handles() -> u32 {
    let mut count = 0;
    // SAFETY: the handle of this process and a valid output.
    let asked = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    assert_ne!(asked, 0);
    count
}

/// Opens a stream like a debugger does, and can start a program that inherits it.
#[test]
#[ignore = "launched as a child process by pipe tests"]
#[allow(clippy::zombie_processes)]
fn writer_helper() {
    let name = std::env::var(NAME).unwrap();
    let mut pipe = None;
    println!("ready");
    for line in io::stdin().lines() {
        match line.unwrap().as_str() {
            "open" => pipe = Some(open(&name).unwrap()),
            "write" => pipe.as_ref().unwrap().write_all(b"written").unwrap(),
            "heir" => {
                let pipe = pipe.as_ref().unwrap().try_clone().unwrap();
                println!("heir {}", idle_program().stdout(pipe).spawn().unwrap().id());
            }
            other => panic!("{other}"),
        }
        println!("done");
    }
}

fn writer_command(session: &SessionId) -> Command {
    let mut command = Helper::command(module_path!(), "writer_helper");
    command.env(NAME, pipe_name(session, Stream::Stdout));
    command
}

/// Has the pipes of a session until it is ended, and nothing else in its process.
#[test]
#[ignore = "launched as a child process by pipe tests"]
fn owner_helper() {
    let mut fixture = Fixture::new();
    fixture.session = std::env::var(NAME).unwrap().parse().unwrap();
    let mut sinks = None;
    println!("ready");
    for line in io::stdin().lines() {
        match line.unwrap().as_str() {
            "create" => sinks = Some(fixture.sinks()),
            "many" => {
                drop(sinks.take());
                let mut before = 0;
                for round in 0..300 {
                    let next = fixture.next();
                    let sinks = next.sinks();
                    // Nobody, a writer that stays, and one that comes and goes.
                    let writer = (round % 3 > 0).then(|| next.open(Stream::Stdout).unwrap());
                    if round % 3 == 2 {
                        drop(writer);
                        next.wait_for(Stream::Stdout, |state, _| state == StreamState::Ended);
                    }
                    Sinks::create(&next.session, &next.output).unwrap_err();
                    finish(sinks);
                    // Not counting what the first use of these functions leaves.
                    if round == 50 {
                        before = handles();
                    }
                }
                println!("handles {before} {}", handles());
            }
            other => panic!("{other}"),
        }
        println!("done");
    }
}

#[test]
fn the_names_are_those_of_the_session() {
    let session = SessionId::random().unwrap();
    assert_eq!(
        BOTH.map(|stream| pipe_name(&session, stream)),
        [
            format!(r"\\.\pipe\atc-debugger-{session}-out"),
            format!(r"\\.\pipe\atc-debugger-{session}-err"),
        ]
    );
}

#[test]
fn streams_are_separate_and_visible_before_the_writer_ends() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    assert!(!sinks.connected());
    let mut stdout = fixture.open(Stream::Stdout).unwrap();
    fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Connected);
    // One connected stream is not enough.
    assert!(!sinks.connected());
    assert_eq!(fixture.state(Stream::Stderr), StreamState::Waiting);
    let mut stderr = fixture.open(Stream::Stderr).unwrap();
    fixture.wait_for(Stream::Stderr, |state, _| state == StreamState::Connected);
    assert!(sinks.connected());

    stdout.write_all(b"out\n").unwrap();
    stderr.write_all(b"err\n").unwrap();
    fixture.wait_for(Stream::Stdout, |_, length| length == 4);
    fixture.wait_for(Stream::Stderr, |_, length| length == 4);
    assert_eq!(fixture.text(Stream::Stdout), "out\n");
    assert_eq!(fixture.text(Stream::Stderr), "err\n");

    drop(stdout);
    fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Ended);
    assert_eq!(fixture.state(Stream::Stderr), StreamState::Connected);
    // Nor is one that was connected.
    assert!(!sinks.connected());
    finish(sinks);
    assert_eq!(fixture.state(Stream::Stdout), StreamState::Ended);
    assert_eq!(fixture.state(Stream::Stderr), StreamState::Cancelled);
}

#[test]
fn a_missing_writer_is_not_an_end_and_can_be_cancelled() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    std::thread::sleep(Duration::from_millis(50));
    for stream in BOTH {
        assert_eq!(fixture.state(stream), StreamState::Waiting);
        assert!(sinks.client(stream).is_none());
    }
    let started = Instant::now();
    finish(sinks);
    assert!(started.elapsed() < Duration::from_secs(2));
    for stream in BOTH {
        assert_eq!(fixture.state(stream), StreamState::Cancelled);
        assert_eq!(code(fixture.open(stream)), Some(ERROR_FILE_NOT_FOUND));
    }
}

#[test]
fn a_silent_writer_is_not_an_end_and_can_be_cancelled() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    let mut writers = BOTH.map(|stream| fixture.open(stream).unwrap());
    // Not even this is something to read, or the end.
    let mut written = u32::MAX;
    // SAFETY: an open handle, no data, and a valid output.
    let wrote = unsafe {
        windows_sys::Win32::Storage::FileSystem::WriteFile(
            writers[0].as_raw_handle(),
            std::ptr::null(),
            0,
            &mut written,
            std::ptr::null_mut(),
        )
    };
    assert_eq!((wrote, written), (1, 0));
    for stream in BOTH {
        fixture.wait_for(stream, |state, _| state == StreamState::Connected);
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(sinks.connected());
    let started = Instant::now();
    finish(sinks);
    assert!(started.elapsed() < Duration::from_secs(2));
    for (stream, writer) in BOTH.into_iter().zip(&mut writers) {
        assert_eq!(fixture.state(stream), StreamState::Cancelled);
        assert_eq!(fixture.text(stream), "");
        // A program that goes on is told.
        assert!(writer.write_all(b"late").is_err());
    }
}

#[test]
fn reads_on_after_the_limit_and_takes_what_is_left_when_cancelled() {
    const MIB: usize = 1024 * 1024;
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    let mut stdout = fixture.open(Stream::Stdout).unwrap();
    let mut stderr = fixture.open(Stream::Stderr).unwrap();
    let block = vec![b'x'; MIB];
    // Blocks forever if the reader stops at the limit.
    for _ in 0..12 {
        stdout.write_all(&block).unwrap();
    }
    // Less than the pipe holds, so it can still be there when the reader is cancelled.
    stderr.write_all(&block[..50_000]).unwrap();
    finish(sinks);
    let chunk = fixture.output.stream(Stream::Stdout).read_from(0, 0);
    assert_eq!(chunk.dropped, 4 * MIB as u64);
    let last = fixture
        .output
        .stream(Stream::Stdout)
        .read_from(8 * MIB - 1, 2);
    assert_eq!((last.bytes.len(), last.next), (1, 8 * MIB));
    assert_eq!(fixture.text(Stream::Stderr).len(), 50_000);
}

/// The writers are faster than the reader here, and something is in the pipe at every moment.
#[test]
fn a_program_that_never_stops_writing_cannot_hold_up_the_end() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    let writers = BOTH.map(|stream| {
        let mut pipe = fixture.open(stream).unwrap();
        std::thread::spawn(move || {
            let block = [b'x'; 100_000];
            while pipe.write_all(&block).is_ok() {}
        })
    });
    for stream in BOTH {
        fixture.wait_for(stream, |_, length| length > 1_000_000);
    }
    let started = Instant::now();
    finish(sinks);
    assert!(started.elapsed() < Duration::from_secs(5));
    for writer in writers {
        writer.join().unwrap();
    }
}

#[test]
fn a_writer_that_comes_and_goes_at_once_is_seen_with_what_it_wrote() {
    for round in 0..100 {
        let fixture = Fixture::new();
        let sinks = fixture.sinks();
        let mut writer = fixture.open(Stream::Stdout).unwrap();
        if round % 2 == 0 {
            writer.write_all(b"short").unwrap();
        }
        drop(writer);
        fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Ended);
        let expected = if round % 2 == 0 { "short" } else { "" };
        assert_eq!(fixture.text(Stream::Stdout), expected);
        assert!(!sinks.connected());
        assert_eq!(fixture.state(Stream::Stderr), StreamState::Waiting);
    }
}

#[test]
fn a_pipe_takes_one_writer_in_its_life() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    let writer = fixture.open(Stream::Stdout).unwrap();
    fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Connected);
    assert_eq!(code(fixture.open(Stream::Stdout)), Some(ERROR_PIPE_BUSY));
    // A copy of its handle is the same writer, like that of a program that inherits it.
    let mut copy = writer.try_clone().unwrap();
    drop(writer);
    copy.write_all(b"copy").unwrap();
    fixture.wait_for(Stream::Stdout, |_, length| length == 4);
    assert_eq!(fixture.state(Stream::Stdout), StreamState::Connected);
    drop(copy);
    fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Ended);
    // Nobody can continue it, and the name stays in use.
    assert!(fixture.open(Stream::Stdout).is_err());
    let name = pipe_name(&fixture.session, Stream::Stdout);
    assert!(create_pipe(&name, PIPE_ACCESS_INBOUND).is_err());
    assert_eq!(fixture.text(Stream::Stdout), "copy");
    drop(sinks);
}

#[test]
fn names_in_use_are_refused_and_left_alone() {
    let fixture = Fixture::new();
    // A pipe of somebody else that would take any number of others with its name.
    let name = pipe_name(&fixture.session, Stream::Stderr);
    let wide = name.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: plain system call. A successful one returns an owned handle.
    let other = unsafe {
        let pipe = CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE,
            PIPE_UNLIMITED_INSTANCES,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_ne!(pipe, INVALID_HANDLE_VALUE);
        OwnedHandle::from_raw_handle(pipe)
    };
    let error = Sinks::create(&fixture.session, &fixture.output).unwrap_err();
    assert!(error.to_string().contains(&name), "{error}");
    // The first pipe that was created for the refused pair is gone again.
    let missing = code(fixture.open(Stream::Stdout));
    assert_eq!(missing, Some(ERROR_FILE_NOT_FOUND));
    // Nobody reads the other one, but it is there.
    let client = fixture.open(Stream::Stderr).unwrap();
    drop((client, other));

    // The same with the pipes of this module, also if nobody has connected.
    let next = fixture.next();
    let sinks = next.sinks();
    // Nobody can add an instance of their own, which could take the writer.
    let wide = pipe_name(&next.session, Stream::Stdout)
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    // SAFETY: plain system call with a name that ends with a zero.
    let added = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_INBOUND,
            PIPE_TYPE_BYTE,
            PIPE_UNLIMITED_INSTANCES,
            0,
            0,
            0,
            std::ptr::null(),
        )
    };
    assert_eq!(added, INVALID_HANDLE_VALUE);
    assert!(Sinks::create(&next.session, &fixture.output).is_err());
    let _writer = next.open(Stream::Stdout).unwrap();
    next.wait_for(Stream::Stdout, |state, _| state == StreamState::Connected);
    assert!(Sinks::create(&next.session, &fixture.output).is_err());
    assert_eq!(next.state(Stream::Stdout), StreamState::Connected);
    finish(sinks);
    finish(next.next().sinks());
}

#[test]
fn a_pipe_is_private_and_local() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    for stream in BOTH {
        let pipe = &sinks.sink(stream)._pipe;
        // `FILE_ALL_ACCESS`.
        access::assert_only_this_user(&**pipe, 0x001F_01FF);
        let mut flags = u32::MAX;
        // SAFETY: an open handle and a valid output.
        let asked = unsafe { GetHandleInformation(pipe.as_raw_handle(), &mut flags) };
        assert_ne!(asked, 0);
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);

        // By way of the network, even if it is the same user on the same computer.
        let name = pipe_name(&fixture.session, stream);
        let remote = name.replacen(r"\\.\", r"\\localhost\", 1);
        assert!(open(&remote).is_err());
        assert_eq!(fixture.state(stream), StreamState::Waiting);
        // The program can only write.
        let reading = File::open(&name);
        assert_eq!(code(reading), Some(ERROR_ACCESS_DENIED));
    }
}

#[test]
fn generations_do_not_mix() {
    let first = Fixture::new();
    let sinks = first.sinks();
    let mut old = BOTH.map(|stream| first.open(stream).unwrap());
    for (stream, writer) in BOTH.into_iter().zip(&mut old) {
        writer.write_all(b"old").unwrap();
        first.wait_for(stream, |_, length| length == 3);
    }
    finish(sinks);

    // The writers of the first generation still have their ends.
    let second = first.next();
    let sinks = second.sinks();
    for (stream, writer) in BOTH.into_iter().zip(&mut old) {
        assert!(writer.write_all(b"late").is_err());
        assert_eq!(second.state(stream), StreamState::Waiting);
    }
    let mut new = BOTH.map(|stream| second.open(stream).unwrap());
    for (stream, writer) in BOTH.into_iter().zip(&mut new) {
        writer.write_all(b"new").unwrap();
        second.wait_for(stream, |_, length| length == 3);
        assert_eq!(second.text(stream), "new");
        assert_eq!(first.text(stream), "old");
        assert_eq!(first.state(stream), StreamState::Cancelled);
    }
    assert!(sinks.connected());
    drop(old);
    std::thread::sleep(Duration::from_millis(20));
    assert!(sinks.connected());
}

/// Why the processes of a generation must have ended before the next one gets its pipes.
#[test]
fn a_process_that_opens_the_name_late_gets_the_next_pipe_but_is_known() {
    let _quiet = quiet();
    let first = Fixture::new();
    let old_job = new_job();
    let mut old = Member::start(&old_job, &writer_command(&first.session));
    old.expect("ready");
    finish(first.sinks());

    // The wrong order: it still runs.
    let second = first.next();
    let sinks = second.sinks();
    old.tell("open");
    old.expect("done");
    second.wait_for(Stream::Stdout, |state, _| state == StreamState::Connected);
    let client = sinks.client(Stream::Stdout).unwrap();
    assert_eq!(client.id(), old.process.id());
    assert!(old_job.contains(client).unwrap());
    assert!(!new_job().contains(client).unwrap());
    finish(sinks);

    // The right one.
    assert_eq!(old_job.end(&alone, LIMIT), Ending::Confirmed);
    let third = first.next();
    let sinks = third.sinks();
    let job = new_job();
    let mut new = Member::start(&job, &writer_command(&first.session));
    new.expect("ready");
    new.tell("open");
    new.expect("done");
    third.wait_for(Stream::Stdout, |state, _| state == StreamState::Connected);
    let client = sinks.client(Stream::Stdout).unwrap();
    assert!(job.contains(client).unwrap());
    // It had started when the connection was seen; the other stream has not been connected.
    let at = sinks.connected_at(Stream::Stdout).unwrap();
    assert!(client.started_by(at));
    assert!(!client.started_by(at - Duration::from_secs(3600)));
    assert!(sinks.connected_at(Stream::Stderr).is_none());
}

/// A debugger opens the streams, and the program inherits them.
#[test]
fn the_stream_goes_on_after_the_process_that_opened_it() {
    let fixture = Fixture::new();
    let sinks = fixture.sinks();
    let job = new_job();
    let mut writer = Member::start(&job, &writer_command(&fixture.session));
    writer.expect("ready");
    for command in ["open", "write"] {
        writer.tell(command);
        writer.expect("done");
    }
    writer.tell("heir");
    let heir = writer.expect("heir ").parse().unwrap();
    let heir = Process::with_number(heir).unwrap().unwrap();
    let client = sinks.client(Stream::Stdout).unwrap();
    assert_eq!(client.id(), writer.process.id());

    end(&writer.process);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(fixture.state(Stream::Stdout), StreamState::Connected);
    end(&heir);
    fixture.wait_for(Stream::Stdout, |state, _| state == StreamState::Ended);
    assert!(fixture.text(Stream::Stdout).starts_with("written"));
}

/// As if it crashed.
fn end(process: &Process) {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    let number = u32::try_from(process.id().pid).unwrap();
    // SAFETY: plain system calls. The process is held, so this is still its number.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, number);
        assert!(!handle.is_null());
        let handle = OwnedHandle::from_raw_handle(handle);
        assert_ne!(TerminateProcess(handle.as_raw_handle(), 1), 0);
    }
    assert!(process.wait(LIMIT).unwrap());
}

#[test]
fn an_owner_that_is_gone_leaves_no_pipe_and_no_waiting_writer() {
    let fixture = Fixture::new();
    let mut command = Helper::command(module_path!(), "owner_helper");
    let mut owner = Helper::start(command.env(NAME, fixture.session.as_str()));
    owner.expect("ready");
    owner.tell("create");
    owner.expect("done");
    let mut writer = fixture.open(Stream::Stdout).unwrap();
    let writing = std::thread::spawn(move || while writer.write_all(&[0; 100_000]).is_ok() {});
    assert!(Sinks::create(&fixture.session, &fixture.output).is_err());
    owner.child.kill().unwrap();
    owner.child.wait().unwrap();
    writing.join().unwrap();
    finish(fixture.sinks());
}

#[test]
fn nothing_is_left_of_many_generations() {
    let fixture = Fixture::new();
    let mut command = Helper::command(module_path!(), "owner_helper");
    let mut owner = Helper::start(command.env(NAME, fixture.session.as_str()));
    owner.expect("ready");
    owner.tell("many");
    let counted = owner.expect("handles ");
    let (before, after) = counted.split_once(' ').unwrap();
    let difference = after.parse::<i64>().unwrap() - before.parse::<i64>().unwrap();
    // 250 rounds. Threads that the system adds in between have a few handles of their own.
    assert!(difference < 50, "{counted}");
}

/// Readers whose cancellation does not take, as when `CancelIoEx` fails (DBG1_WC3_DESIGN.md 10.2).
fn stuck(fixture: &Fixture) -> (Sinks, [File; 2]) {
    CANCEL_FAILS.set(true);
    let sinks = Sinks::create(&fixture.session, &fixture.output);
    CANCEL_FAILS.set(false);
    let sinks = sinks.unwrap();
    let writers = BOTH.map(|stream| fixture.open(stream).unwrap());
    for stream in BOTH {
        fixture.wait_for(stream, |state, _| state == StreamState::Connected);
    }
    // Each reader waits for its read now, which only a write or the end of the writer completes.
    std::thread::sleep(Duration::from_millis(20));
    (sinks, writers)
}

/// A reader that does not stop is not waited for beyond the limit. It is left with its pipe, its
/// buffer, and its operation, and goes on until the system is done with that operation, also when
/// it completes with data; only then does it let go of them. Meanwhile the output counts as
/// incomplete, and the pipe keeps its name.
#[test]
fn a_reader_whose_cancellation_does_not_take_is_left_with_what_it_uses() {
    let fixture = Fixture::new();
    let (sinks, mut writers) = stuck(&fixture);
    let started = Instant::now();
    let finished = sinks.finish_within(Duration::from_millis(200));
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(200) && took < Duration::from_secs(2),
        "{took:?}"
    );
    assert!(!finished.is_complete());
    let Finished::Detached(lingering) = finished else {
        panic!("{finished:?}");
    };
    assert_eq!(lingering.streams(), BOTH);
    assert!(!lingering.have_stopped());
    for stream in BOTH {
        // Nothing is read for the output any more.
        assert_eq!(fixture.state(stream), StreamState::Cancelled);
    }

    // A write completes the operation into the buffer that the reader still owns. The reader goes
    // on with the next one, which does not end either.
    writers[0].write_all(b"late").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(!lingering.have_stopped());
    assert_eq!(fixture.text(Stream::Stdout), "");
    let next = fixture.next();
    assert!(Sinks::create(&next.session, &next.output).is_err());

    // Once the writers are gone, the operations are over and the readers let go of everything.
    drop(writers);
    assert!(wait_until(LIMIT, || lingering.have_stopped()));
    assert!(wait_until(LIMIT, || names_are_free(&fixture)));
    finish(next.sinks());
}

/// Dropping sinks whose readers do not stop does not wait without a limit either.
#[test]
fn sinks_that_are_dropped_do_not_wait_for_a_reader_that_does_not_stop() {
    let fixture = Fixture::new();
    let (sinks, writers) = stuck(&fixture);
    let started = Instant::now();
    drop(sinks);
    let took = started.elapsed();
    assert!(
        took >= FINISH_LIMIT && took < FINISH_LIMIT + Duration::from_secs(2),
        "{took:?}"
    );
    for stream in BOTH {
        assert_eq!(fixture.state(stream), StreamState::Cancelled);
    }
    drop(writers);
    assert!(wait_until(LIMIT, || names_are_free(&fixture)));
}

/// Whether no pipe has the names of the session.
fn names_are_free(fixture: &Fixture) -> bool {
    BOTH.iter().all(|stream| {
        matches!(fixture.open(*stream), Err(error)
            if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32))
    })
}
