use super::*;
use crate::debugger::platform::windows::job::Ending;
use crate::debugger::platform::windows::job::tests::{alone, new_job};
use crate::debugger::platform::windows::test_support::{Helper, Member, idle_program, quiet};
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
                    sinks.finish();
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
    sinks.finish();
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
    sinks.finish();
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
    sinks.finish();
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
    sinks.finish();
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
    sinks.finish();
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
    assert!(create_pipe(&pipe_name(&fixture.session, Stream::Stdout)).is_err());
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
    sinks.finish();
    next.next().sinks().finish();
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
    sinks.finish();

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
    first.sinks().finish();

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
    sinks.finish();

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
    fixture.sinks().finish();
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
