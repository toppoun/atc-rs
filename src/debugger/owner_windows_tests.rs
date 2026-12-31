//! The owner on Windows against a scripted editor and host, and against the real host in another
//! process: the real files, locks, jobs, ledgers, and pipes, but no editor and no GDB. The program
//! of a run is this test program (`program_helper`), started in the job of its adapter, which opens
//! the pipes the way GDB does for it and records itself the way the hook of GDB will (DBG1-WD).
//!
//! These are the contracts of `owner_tests.rs` (macOS) as far as they hold on Windows, and those of
//! DBG1_WC3_DESIGN.md 20.9 (C-1 to C-9). The records here are made with the ordinary rights of a
//! user where the test plays the host, since the elevated runners of the CI are refused everywhere
//! (S-9); tests with the real host expect what the real configuration gets.

use super::*;
use crate::debugger::adapter::AdapterKind;
use crate::debugger::bridge::{
    AdapterEnd, AdapterProcess, AdapterResult, AdapterStarted, EditorEvent, EditorNotice, Go, LOST,
    Left, Lost, ProcessId, REQUEST, Ready, Request, STOP, StopCause,
};
use crate::debugger::output::Outputs;
use crate::debugger::owner::{
    Action, EndHandle, Launch, Prepared, Publisher, SessionHandle, Shared, read_with, spawn,
    tests_support,
};
use crate::debugger::platform::host::{HostProof, HostResult};
use crate::debugger::platform::test_support::{Helper, Member, hiding, idle_program, quiet};
use crate::debugger::platform::{
    Debugged, Ending, Observed, job_name, observe, pipe_name, restrict,
};
use crate::debugger::session::Limits;
use crate::debugger::types::{EndKind, EndReason, SourceContent};
use crate::debugger::values::{ValueStore, ValuesStatus, ValuesView, ViewSize};
use serde::Serialize;
use serde_json::json;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

const WAIT: Duration = Duration::from_secs(30);
const INSTANCE: &str = "test-window";
/// Of "int main() {}\n".
const SOURCE_SHA256: &str = "bc8bb8e433bf65214540115414c821c904b2a30d60a3ac0424bf9b77a00024b7";

// What the tests tell the processes that they start.
const BASE: &str = "ATC_TEST_OWNER_BASE";
const SESSION_ID: &str = "ATC_TEST_OWNER_SESSION";
const GENERATION: &str = "ATC_TEST_OWNER_GENERATION";
const NONCE: &str = "ATC_TEST_OWNER_NONCE";
const WORK: &str = "ATC_TEST_OWNER_WORK";

fn limits() -> Limits {
    Limits {
        claim: WAIT,
        other_window: Duration::from_millis(50),
        stop: Duration::from_millis(100),
        ..Limits::default()
    }
}

fn store(base: &Path) -> Store {
    Store::open_at(base, &["atc", "debugger"]).unwrap()
}

/// The account of this process with the ordinary rights of a user, the configuration that has been
/// verified.
fn standard() -> Account {
    let account = Account::current().unwrap();
    let user = serde_json::to_value(&account).unwrap()["user"].clone();
    let standard = changed(&account, |value| {
        value["integrity"] = json!(0x2000);
        value["elevated"] = json!(false);
        value["owner"] = user;
    });
    assert_eq!(standard.support(), Ok(Support::Standard));
    standard
}

fn changed(account: &Account, change: impl FnOnce(&mut serde_json::Value)) -> Account {
    let mut value = serde_json::to_value(account).unwrap();
    change(&mut value);
    serde_json::from_value(value).unwrap()
}

fn elevated(account: &Account) -> Account {
    changed(account, |value| {
        value["integrity"] = json!(0x3000);
        value["elevated"] = json!(true);
        value["owner"] = json!("S-1-5-32-544");
    })
}

/// Whether this process runs the way that is supported; the runners of the CI do not.
fn runs_standard() -> bool {
    Account::current().unwrap().support() == Ok(Support::Standard)
}

fn until<T>(what: &str, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Writes what a session needs before its owner runs: the input, a program, the request, and the
/// source that it names.
fn prepare_files(store: &Store, session: &SessionId, directory: &SessionDir, contest: &Path) {
    directory
        .root
        .create_file(SessionDir::INPUT, b"1 2\n")
        .unwrap();
    directory
        .program
        .create_file(PROGRAM, b"not run by these tests")
        .unwrap();
    std::fs::create_dir_all(contest).unwrap();
    std::fs::write(contest.join("A.cpp"), "int main() {}\n").unwrap();
    let request = Request {
        protocol: PROTOCOL,
        session: session.clone(),
        name: "A.cpp (Sample 1)".into(),
        language: "cpp".into(),
        adapter: AdapterKind::Gdb.name().into(),
        contest_directory: contest.to_path_buf(),
        source: contest.join("A.cpp"),
        source_sha256: SOURCE_SHA256.into(),
    };
    directory.root.publish(REQUEST, &request).unwrap();
    store
        .requests
        .publish(&format!("{session}.json"), &request)
        .unwrap();
}

/// A session with its owner in this process.
struct Fixture {
    base: PathBuf,
    work: PathBuf,
    id: SessionId,
    account: Account,
    handle: SessionHandle,
    notices: u32,
    /// The last field: dropping `handle` waits for the owner, which may write into the directory.
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new(limits: Limits) -> Self {
        Self::with(limits, standard())
    }

    /// With the session made for `account`.
    fn with(limits: Limits, account: Account) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("state");
        Self::made(temp, base, limits, account)
    }

    /// In the state directory `base`, which another session used before.
    fn in_state(base: &Path, limits: Limits) -> Self {
        let temp = tempfile::tempdir().unwrap();
        Self::made(temp, base.to_path_buf(), limits, standard())
    }

    fn made(temp: tempfile::TempDir, base: PathBuf, limits: Limits, account: Account) -> Self {
        Self::entered(|_| Ok(()), temp, base, limits, account)
    }

    /// `enter` is that of `spawn_in`.
    fn entered<E: Send + 'static>(
        enter: impl FnOnce(EndHandle) -> io::Result<E>,
        temp: tempfile::TempDir,
        base: PathBuf,
        limits: Limits,
        account: Account,
    ) -> Self {
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let store = store(&base);
        let (id, directory, locks) = create(&store, &account).unwrap();
        prepare_files(&store, &id, &directory, &temp.path().join("contest"));
        let launch = Launch {
            adapter: AdapterKind::Gdb,
            files: HeldFiles::open(&directory).unwrap(),
        };
        let made = id.clone();
        let handle = Owner::spawn_in(enter, store, made, directory, locks, launch, limits).unwrap();
        Self {
            base,
            work,
            id,
            account,
            handle,
            notices: 0,
            _temp: temp,
        }
    }

    fn store(&self) -> Store {
        store(&self.base)
    }

    /// The session, opened for a moment: an open directory would keep it from being removed.
    fn files(&self) -> SessionDir {
        SessionDir::open(&self.store().sessions, &self.id).unwrap()
    }

    fn claim(&self) {
        let claim = Claim {
            session: self.id.clone(),
            instance: INSTANCE.parse().unwrap(),
        };
        self.files().root.publish(CLAIM, &claim).unwrap();
    }

    fn notice(&mut self, start: u32, event: EditorEvent) {
        self.notices += 1;
        self.numbered_notice(self.notices, start, event);
    }

    /// The same under `number`, for a test that does not write them in order.
    fn numbered_notice(&self, number: u32, start: u32, event: EditorEvent) {
        self.publish_notice(number, start, event, false);
    }

    fn publish_notice(&self, number: u32, start: u32, event: EditorEvent, certain: bool) {
        let notice = EditorNotice {
            start: EditorStart(start),
            certain,
            launch_failed: false,
            event,
        };
        self.files()
            .status
            .publish(&format!("{number}.json"), &notice)
            .unwrap();
    }

    /// One that can mean nothing else. Returns once the owner has read it.
    fn certain_notice(&mut self, start: u32, event: EditorEvent) {
        self.notices += 1;
        self.publish_notice(self.notices, start, event, true);
        self.until_removed(self.notices);
    }

    /// A host that holds its number and registered, with the account of the session.
    fn host(&self, number: u32) -> Host {
        self.host_as(number, &self.account.clone())
    }

    fn host_as(&self, number: u32, account: &Account) -> Host {
        let host = self.unseen_host(number);
        self.register(&host, account);
        host
    }

    /// A host that holds its number and has not registered yet.
    fn unseen_host(&self, number: u32) -> Host {
        let adapter = AdapterInstanceId(number);
        let lock = self.files().adapters.file(&bridge::adapter_lock(adapter));
        Host {
            adapter,
            nonce: Nonce::random().unwrap(),
            lock: Some(FileLock::create(&lock).unwrap()),
            job: None,
        }
    }

    fn register(&self, host: &Host, account: &Account) {
        let started = HostStarted {
            started: AdapterStarted {
                protocol: PROTOCOL,
                adapter: host.adapter,
                nonce: host.nonce.clone(),
                start: EditorStart(host.adapter.0),
            },
            account: account.clone(),
        };
        self.files()
            .adapters
            .publish(&numbered(host.adapter.0, "started"), &started)
            .unwrap();
    }

    /// The host asks for generation `number`.
    fn request(&self, host: &Host, number: u32) -> Nonce {
        let nonce = Nonce::random().unwrap();
        let request = GenerationRequest {
            session: self.id.clone(),
            adapter: host.adapter,
            adapter_nonce: host.nonce.clone(),
            generation: ExecutionGeneration(number),
            nonce: nonce.clone(),
        };
        self.files()
            .generations
            .publish(&numbered(number, "request"), &request)
            .unwrap();
        nonce
    }

    fn read<T: serde::de::DeserializeOwned>(&self, number: u32, kind: &str) -> T {
        let name = numbered(number, kind);
        until(&name, || self.files().generations.read(&name).unwrap())
    }

    fn publish<T: Serialize>(&self, number: u32, kind: &str, value: &T) {
        self.files()
            .generations
            .publish(&numbered(number, kind), value)
            .unwrap();
    }

    /// The owner permitted the request of `host` for generation `number` in the job of `host`,
    /// which the host opens.
    fn granted(&self, host: &mut Host, number: u32, nonce: &Nonce) {
        let ready = self.read::<Ready>(number, "ready");
        assert_eq!(
            (
                &ready.session,
                ready.adapter,
                ready.generation.0,
                &ready.nonce
            ),
            (&self.id, host.adapter, number, nonce)
        );
        let job = match ready.answer {
            ReadyAnswer::Launch {
                grant: Grant::Job { job },
            } => job,
            other => panic!("generation {number}: {other:?}"),
        };
        assert_eq!(job, job_name(&self.id, host.adapter));
        host.job = Some(Job::open(&job).unwrap().expect("the owner made the job"));
    }

    fn refusal(&self, number: u32) -> String {
        match self.read::<Ready>(number, "ready").answer {
            ReadyAnswer::Refused { message } => message,
            ReadyAnswer::Launch { .. } => panic!("request {number} was permitted"),
        }
    }

    /// The program of a run, started in the job of `host`, recorded, with both streams open.
    fn start(&self, host: &Host, number: u32, nonce: &Nonce) -> Program {
        let mut program = Program::start(host.job.as_ref().unwrap());
        self.publish(
            number,
            "launched",
            &Launched {
                nonce: nonce.clone(),
                process: program.member.process.id(),
            },
        );
        program.tell(&format!("open {}", self.id));
        program
    }

    /// One whole start, up to the permission to run.
    fn run(&self, host: &mut Host, number: u32) -> Program {
        let nonce = self.request(host, number);
        self.granted(host, number, &nonce);
        let program = self.start(host, number, &nonce);
        let go = self.read::<Go>(number, "go");
        assert!(go.proceed && go.nonce == nonce, "{go:?}");
        program
    }

    /// The next event other than [`Event::Output`], which says only that output may have come.
    fn event(&self) -> Event {
        until("an event", || {
            self.handle
                .next_event(Duration::from_millis(10))
                .filter(|event| !matches!(event, Event::Output { .. }))
        })
    }

    fn completion(&self) -> Completion {
        self.ends().1
    }

    /// Waits for the end. With what was told until then about how runs ended.
    fn ends(&self) -> (Vec<Event>, Completion) {
        let mut ends = Vec::new();
        let completion = until("the end", || {
            match self.handle.next_event(Duration::from_millis(10)) {
                Some(Event::Completed(completion)) => return Some(completion),
                Some(
                    event @ (Event::Exited { .. }
                    | Event::ExitUnknown { .. }
                    | Event::Stopped { .. }),
                ) => ends.push(event),
                _ => {}
            }
            None
        });
        (ends, completion)
    }

    fn output(&self, number: u32, stream: Stream) -> Option<Vec<u8>> {
        self.handle
            .output(ExecutionGeneration(number), stream, 0, 1 << 20)
            .map(|chunk| chunk.bytes)
    }

    fn wait_for_output(&self, number: u32, stream: Stream, expected: &[u8]) {
        until("output", || {
            (self.output(number, stream)? == expected).then_some(())
        });
    }

    fn owner_lock_is_free(&self) -> bool {
        !is_locked(&self.files().owner_lock()).unwrap()
    }

    fn assert_everything_is_removed(&self) {
        let store = self.store();
        assert!(store.sessions.names().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
        assert!(store.requests.names().unwrap().is_empty());
    }

    fn assert_kept(&self) {
        assert!(self.store().sessions.contains(self.id.as_str()).unwrap());
    }
}

/// A host that the test plays.
struct Host {
    adapter: AdapterInstanceId,
    nonce: Nonce,
    lock: Option<FileLock>,
    job: Option<Job>,
}

impl Host {
    /// The adapter ended this way, and the host is done: it records that, closes the job, and
    /// releases its lock. It proves nothing about the processes.
    fn end(mut self, fixture: &Fixture, end: AdapterEnd) {
        let result = HostResult {
            result: AdapterResult {
                nonce: self.nonce.clone(),
                end,
                left: Left::default(),
            },
            session: fixture.id.clone(),
            adapter: self.adapter,
            job: self
                .job
                .as_ref()
                .map(|_| job_name(&fixture.id, self.adapter)),
            generation: None,
            account: fixture.account.clone(),
            boot: boot_session().unwrap(),
            proof: None,
        };
        fixture
            .files()
            .adapters
            .publish(&numbered(self.adapter.0, "result"), &result)
            .unwrap();
        self.vanish();
    }

    /// The same once it proved the end of the job, whose program has ended.
    fn end_with_proof(mut self, fixture: &Fixture) {
        let result = HostResult {
            result: AdapterResult {
                nonce: self.nonce.clone(),
                end: AdapterEnd::Stopped {
                    cause: StopCause::OwnerGone,
                },
                left: Left {
                    reclaimed: true,
                    ..Left::default()
                },
            },
            session: fixture.id.clone(),
            adapter: self.adapter,
            job: Some(job_name(&fixture.id, self.adapter)),
            generation: Some(ExecutionGeneration::FIRST),
            account: fixture.account.clone(),
            boot: boot_session().unwrap(),
            proof: Some(HostProof {
                members: 1,
                support: Support::Standard,
                in_time: false,
            }),
        };
        fixture
            .files()
            .adapters
            .publish(&numbered(self.adapter.0, "result"), &result)
            .unwrap();
        self.vanish();
    }

    /// Ends without a record, as when it is ended.
    fn vanish(&mut self) {
        self.job = None;
        self.lock = None;
    }
}

/// The program of a run: this test program, which writes to the pipes of the session when it is
/// told to.
struct Program {
    member: Member,
}

impl Program {
    fn start(job: &Job) -> Self {
        let command = Helper::command(module_path!(), "program_helper");
        let mut member = Member::start(job, &command);
        member.expect("program ready");
        Self { member }
    }

    fn tell(&mut self, line: &str) {
        self.member.tell(line);
        self.member.expect("program done");
    }

    fn write(&mut self, stream: Stream, text: &str) {
        let name = match stream {
            Stream::Stdout => "out",
            Stream::Stderr => "err",
        };
        self.tell(&format!("{name} {text}"));
    }

    fn has_ended(&self) -> bool {
        self.member.process.has_ended().unwrap()
    }

    /// Lets it end by itself with `code`, as Windows shows it.
    fn exit(&mut self, code: u32) {
        self.member.tell(&format!("exit {}", code.cast_signed()));
        assert!(self.member.process.wait(WAIT).unwrap());
        assert_eq!(self.member.process.exit_code().unwrap(), Some(code));
    }
}

/// The program of a run. With `GENERATION` set, it is started by the real host: it records itself,
/// opens the pipes, and waits for the permission to run, as GDB and its hook do. Otherwise the test
/// tells it each step. Then it writes what it is told to one of the pipes.
#[test]
#[ignore = "launched as a child process by owner tests"]
fn program_helper() {
    let variable = |name| std::env::var(name).ok();
    let mut pipes: Option<(File, File)> = None;
    let mut values: Option<(File, File)> = None;
    let open = |session: &SessionId| {
        let open = |stream| {
            OpenOptions::new()
                .write(true)
                .open(pipe_name(session, stream))
                .unwrap()
        };
        (open(Stream::Stdout), open(Stream::Stderr))
    };
    if let Some(generation) = variable(GENERATION) {
        let session = variable(SESSION_ID).unwrap().parse::<SessionId>().unwrap();
        let generation = generation.parse::<u32>().unwrap();
        let nonce = variable(NONCE).unwrap().parse::<Nonce>().unwrap();
        {
            let store = store(Path::new(&variable(BASE).unwrap()));
            let directory = SessionDir::open(&store.sessions, &session).unwrap();
            let process = Process::with_number(std::process::id() as i32)
                .unwrap()
                .unwrap();
            let launched = Launched {
                nonce: nonce.clone(),
                process: process.id(),
            };
            directory
                .generations
                .publish(&numbered(generation, "launched"), &launched)
                .unwrap();
        }
        pipes = Some(open(&session));
        let go = until("the permission to run", || {
            let store = store(Path::new(&variable(BASE).unwrap()));
            let directory = SessionDir::open(&store.sessions, &session).ok()?;
            directory
                .generations
                .read::<Go>(&numbered(generation, "go"))
                .ok()
                .flatten()
        });
        if !go.proceed || go.nonce != nonce {
            std::process::exit(3);
        }
        println!("program running");
    } else {
        println!("program ready");
    }
    for line in io::stdin().lines() {
        let line = line.unwrap();
        let (command, rest) = line.split_once(' ').unwrap_or((&line, ""));
        match command {
            "open" => pipes = Some(open(&rest.parse().unwrap())),
            // A stream whose reader is gone takes nothing any more.
            "out" => drop(writeln!(pipes.as_mut().unwrap().0, "{rest}")),
            "err" => drop(writeln!(pipes.as_mut().unwrap().1, "{rest}")),
            // The pipes of the variables of a run, which GDB opens.
            "values" => {
                let (session, generation) = rest.split_once(' ').unwrap();
                let generation = ExecutionGeneration(generation.parse().unwrap());
                let names = Names::new(&session.parse().unwrap(), generation);
                let writer = OpenOptions::new().write(true).open(names.values).unwrap();
                values = Some((File::open(names.view).unwrap(), writer));
            }
            "view" => {
                let mut line = String::new();
                let view = &values.as_ref().unwrap().0;
                BufReader::new(view).read_line(&mut line).unwrap();
                println!("program view {line}");
            }
            "tell" => writeln!(values.as_mut().unwrap().1, "{rest}").unwrap(),
            "exit" => std::process::exit(rest.parse().unwrap()),
            other => panic!("{other}"),
        }
        println!("program done");
    }
}

// ---------------------------------------------------------------------------------------------
// The record of the program.

/// What the owner found out about the program of a run is about the record that it looked at, and no
/// other one (Q-1 of DBG1_WC4_REVIEW_R1.md): a record of another request is never looked at, also
/// for a member of the job, and a record that differs from the one that was looked at is refused,
/// also once a member of the job was accepted.
#[test]
fn what_was_found_out_about_a_program_belongs_to_its_record_alone() {
    let _quiet = quiet();
    let session = SessionId::random().unwrap();
    let adapter = AdapterInstanceId(1);
    let account = Account::current().unwrap();
    let same = SameAccount::admit(&session, adapter, &account, Ok(account.clone())).unwrap();
    let binding = Binding {
        session,
        adapter,
        nonce: Nonce::random().unwrap(),
        generation: ExecutionGeneration(1),
        boot: boot_session().unwrap(),
    };
    let ledger = Ledger::start().unwrap();
    let job = Job::create(&binding.job()).unwrap();
    let watched = ledger.watch(job, binding.clone(), same).unwrap();
    let member = Member::start(watched.job(), &idle_program());
    let mut stranger = idle_program().spawn().unwrap();
    let stranger_id = Process::with_number(stranger.id() as i32)
        .unwrap()
        .unwrap()
        .id();
    let request = Nonce::random().unwrap();
    let permitted = |watched| Permitted {
        binding: binding.clone(),
        nonce: request.clone(),
        watched: Some(watched),
        output: Output::Unknown,
        values: None,
        replacement: Replacement::NotBegun,
        program: None,
        dismissed: None,
    };
    let launched = |nonce: &Nonce, process| Launched {
        nonce: nonce.clone(),
        process,
    };

    let mut first = permitted(watched);
    let recorded = launched(&request, member.process.id());
    assert_eq!(first.check_program(&recorded), Ok(()));
    assert_eq!(first.check_program(&recorded), Ok(()));
    // The answer about a member is not taken for a record that replaced the one looked at.
    for replaced in [
        launched(&request, stranger_id),
        launched(&Nonce::random().unwrap(), member.process.id()),
    ] {
        let refused = first.check_program(&replaced).unwrap_err();
        assert!(refused.contains("changed"), "{refused}");
    }
    assert_eq!(first.check_program(&recorded), Ok(()));

    // A record of another request is not looked at, even for a member of the job, and the right
    // record afterwards is not taken either.
    let mut second = permitted(first.watched.take().unwrap());
    let other = launched(&Nonce::random().unwrap(), member.process.id());
    let refused = second.check_program(&other).unwrap_err();
    assert!(refused.contains("another request"), "{refused}");
    let refused = second.check_program(&recorded).unwrap_err();
    assert!(refused.contains("changed"), "{refused}");

    let _ = stranger.kill();
    let _ = stranger.wait();
}

// ---------------------------------------------------------------------------------------------
// The exit code that Windows recorded.

/// Of an access violation.
const CRASHED: u32 = 0xC000_0005;

/// What an owner holds of the runs of a session, without the owner: each adapter with its job, and
/// with a program that was found in it.
struct Runs {
    state: State,
    adapters: Vec<KnownAdapter>,
    _locks: Locks,
    _temp: tempfile::TempDir,
}

impl Runs {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = store(&temp.path().join("state"));
        let (_, directory, locks) = create(&store, &standard()).unwrap();
        Self {
            state: State::new(&directory).unwrap(),
            adapters: Vec::new(),
            _locks: locks,
            _temp: temp,
        }
    }

    /// The next adapter, which the editor calls `start`. `launch` starts its program in its job.
    fn add<P>(
        &mut self,
        start: u32,
        launch: impl FnOnce(&Job) -> P,
        id: impl FnOnce(&P) -> ProcessId,
    ) -> P {
        let record = &self.state.record;
        let adapter = AdapterInstanceId(self.adapters.len() as u32 + 1);
        let session = record.record.session.clone();
        let account = Ok(record.account.clone());
        let same = SameAccount::admit(&session, adapter, &record.account, account).unwrap();
        let known = KnownAdapter {
            id: adapter,
            nonce: Nonce::random().unwrap(),
            start: EditorStart(start),
            finished: false,
            account: record.account.clone(),
        };
        let binding = Binding {
            session,
            adapter,
            nonce: known.nonce.clone(),
            generation: ExecutionGeneration(adapter.0),
            boot: record.record.boot.clone(),
        };
        let job = Job::create(&binding.job()).unwrap();
        let watched = self.state.ledger.watch(job, binding.clone(), same).unwrap();
        let program = launch(watched.job());
        let nonce = Nonce::random().unwrap();
        let mut permitted = Permitted {
            binding,
            nonce: nonce.clone(),
            watched: Some(watched),
            output: Output::Unknown,
            values: None,
            replacement: Replacement::NotBegun,
            program: None,
            dismissed: None,
        };
        let process = id(&program);
        permitted
            .check_program(&Launched { nonce, process })
            .unwrap();
        self.state.permitted.push(permitted);
        self.adapters.push(known);
        program
    }

    /// With a program that ends when it is told to.
    fn add_program(&mut self, start: u32) -> Program {
        self.add(start, Program::start, |program| program.member.process.id())
    }

    fn job(&self) -> &Job {
        let last = self.state.permitted.last().unwrap();
        last.watched.as_ref().unwrap().job()
    }

    fn own_exit_code(&self, start: u32) -> Option<u32> {
        self.state.own_exit_code(&self.adapters, EditorStart(start))
    }
}

/// The code is that of the program of the adapter that the notice is about, wherever that is among
/// the runs of the session: never that of the last one because it is the last one.
#[test]
fn an_exit_code_is_read_from_the_program_of_the_adapter_that_ended() {
    for codes in [[CRASHED, 0], [0, CRASHED]] {
        let mut runs = Runs::new();
        // The editor does not have to count like the hosts.
        let mut programs = [3, 5].map(|start| (start, runs.add_program(start)));
        for (start, _) in &programs {
            assert_eq!(runs.own_exit_code(*start), None, "it runs");
        }
        // The later one ends first, and that tells nothing about the other one.
        for (index, (start, program)) in programs.iter_mut().enumerate().rev() {
            assert_eq!(runs.own_exit_code(*start), None);
            program.exit(codes[index]);
            assert_eq!(runs.own_exit_code(*start), Some(codes[index]));
        }
        assert_eq!(
            [3, 5].map(|start| runs.own_exit_code(start)),
            codes.map(Some)
        );
        for unknown in [1, 2, 4, 6] {
            assert_eq!(runs.own_exit_code(unknown), None);
        }
    }
}

/// Whatever atc ends has an exit code too, which is not that of the program. The real functions end
/// it here: if they ever give another code, this test fails, and [`ENDED_BY_ATC`] has to follow.
#[test]
fn a_program_that_atc_may_have_ended_has_no_exit_code_of_its_own() {
    let _quiet = quiet();
    type End = fn(&Job, &Process);
    let ends: [(&str, End); 2] = [
        ("the program alone", |job, process| {
            assert!(job.end_member(process.id()).unwrap());
        }),
        ("the whole job", |job, _| {
            assert_eq!(job.end(&|| Ok(true), WAIT), Ending::Confirmed);
        }),
    ];
    for (what, end) in ends {
        let mut runs = Runs::new();
        let program = runs.add_program(1);
        end(runs.job(), &program.member.process);
        assert!(program.member.process.wait(WAIT).unwrap());
        let recorded = program.member.process.recorded_exit_code().unwrap();
        assert_eq!(recorded, Some(ENDED_BY_ATC), "{what}");
        assert_eq!(runs.own_exit_code(1), None, "{what}");
    }

    // One that was created, but never let run.
    let mut runs = Runs::new();
    let (suspended, member) = runs.add(
        1,
        |job| Member::suspended(job, &idle_program()),
        |(_, member)| member.process.id(),
    );
    assert_eq!(runs.own_exit_code(1), None);
    drop(suspended);
    assert!(member.process.wait(WAIT).unwrap());
    let recorded = member.process.recorded_exit_code().unwrap();
    assert_eq!(recorded, Some(ENDED_BY_ATC));
    assert_eq!(runs.own_exit_code(1), None);

    // The owner let go of the job: whatever the code is, the end of the job can be why.
    for code in [CRASHED, 0] {
        let mut runs = Runs::new();
        let mut program = runs.add_program(1);
        program.exit(code);
        assert_eq!(runs.own_exit_code(1), Some(code));
        runs.state.permitted[0].watched = None;
        assert_eq!(runs.own_exit_code(1), None);
    }
}

// ---------------------------------------------------------------------------------------------
// A session from its start to its end.

/// The ordinary way, with a program that ends with an exit code of its own: the session runs, and
/// its files are removed once the owner proved that every process of the job has ended. Nothing of
/// it is left running, and nothing holds its files.
#[test]
fn a_session_runs_and_is_removed_once_its_job_is_proved_to_be_empty() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    assert_eq!(
        fixture.event(),
        Event::Preparing(crate::debugger::types::PrepareStep::Checking)
    );
    assert_eq!(fixture.event(), Event::Published);
    fixture.claim();
    assert_eq!(fixture.event(), Event::Claimed);
    assert!(fixture.store().requests.names().unwrap().is_empty());
    let mut host = fixture.host(1);
    let mut program = fixture.run(&mut host, 1);
    let first = ExecutionGeneration::FIRST;
    assert_eq!(fixture.event(), Event::Launching { generation: first });
    assert_eq!(
        fixture.event(),
        Event::Started {
            generation: first,
            pid: program.member.process.id().pid
        }
    );
    program.write(Stream::Stdout, "out of the program");
    program.write(Stream::Stderr, "error of the program");
    fixture.wait_for_output(1, Stream::Stdout, b"out of the program\n");
    fixture.wait_for_output(1, Stream::Stderr, b"error of the program\n");

    fixture.notice(
        1,
        EditorEvent::Exited {
            restarts: 0,
            exit_code: 3,
        },
    );
    assert_eq!(
        fixture.event(),
        Event::Exited {
            generation: first,
            exit_code: 3
        }
    );
    fixture.notice(1, EditorEvent::Disconnecting);
    // The program still runs: GDB does not take it along here, but the owner ends the job.
    assert!(!program.has_ended());
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    assert_eq!(
        fixture.completion(),
        Completion {
            reason: EndReason::Finished,
            kind: EndKind::Unidentified,
            reclaim: Reclaim::Reclaimed
        }
    );
    assert!(program.has_ended());
    fixture.assert_everything_is_removed();
}

/// Every Restart is a new adapter with a job of its own. The next run is permitted only once the
/// job before it is proved to be empty, it gets the same input but new streams, and nothing of an
/// earlier run reaches it. At the end, the record of the session takes the proofs of every Restart
/// (C-9), so the session is removed.
#[test]
fn restarts_get_jobs_and_streams_of_their_own_and_every_job_is_proved() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let mut program = fixture.run(&mut host, 1);
    program.write(Stream::Stdout, "run 1");
    fixture.wait_for_output(1, Stream::Stdout, b"run 1\n");
    let mut earlier = Vec::new();
    for number in 2..=4 {
        fixture.notice(number - 1, EditorEvent::RestartRequested { restarts: 0 });
        until("the end of the run before", || {
            let expired = fixture.handle.next_event(Duration::from_millis(10));
            matches!(expired, Some(Event::Expired { .. })).then_some(())
        });
        // The run before is expired: what it writes now reaches nobody.
        program.member.tell("out late");
        host.end(&fixture, AdapterEnd::Exited { code: 0 });
        host = fixture.host(number);
        let mut next = fixture.run(&mut host, number);
        assert!(program.has_ended(), "run {}", number - 1);
        next.write(Stream::Stdout, &format!("run {number}"));
        fixture.wait_for_output(number, Stream::Stdout, format!("run {number}\n").as_bytes());
        assert_eq!(fixture.output(number, Stream::Stderr).unwrap(), b"");
        earlier.push(std::mem::replace(&mut program, next));
    }
    assert_eq!(fixture.output(3, Stream::Stdout).unwrap(), b"run 3\n");
    assert!(earlier.iter().all(Program::has_ended));
    fixture.notice(4, EditorEvent::Disconnecting);
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished);
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended());
    fixture.assert_everything_is_removed();
}

/// The extension marks a notice that can mean nothing else, and only that tells what the end was.
/// How it ended changes nothing about what is reclaimed.
#[test]
fn the_kind_of_an_end_comes_from_the_notices_that_are_certain() {
    let code = |exit_code| EditorEvent::Exited {
        restarts: 0,
        exit_code,
    };
    let stop = EditorEvent::Disconnecting;
    for (event, certain, kind) in [
        (code(0), true, EndKind::Finished),
        (code(3), true, EndKind::RuntimeError { exit_code: 3 }),
        (stop.clone(), true, EndKind::StoppedInEditor),
        (code(0), false, EndKind::Unidentified),
        (code(3), false, EndKind::Unidentified),
        (stop, false, EndKind::Unidentified),
    ] {
        let _quiet = quiet();
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let mut host = fixture.host(1);
        let mut program = fixture.run(&mut host, 1);
        // A 0 is compared with what Windows recorded, so the program ends with it.
        if event == code(0) {
            program.exit(0);
        }
        if certain {
            fixture.certain_notice(1, event.clone());
        } else {
            fixture.notice(1, event.clone());
            fixture.until_removed(fixture.notices);
        }
        host.end(&fixture, AdapterEnd::Exited { code: 0 });
        let expected = Completion {
            reason: EndReason::Finished,
            kind,
            reclaim: Reclaim::Reclaimed,
        };
        assert_eq!(fixture.completion(), expected, "{event:?} {certain}");
    }
}

/// GDB tells 0 for a program that died of an exception, and for one that it let go of. What is told
/// of the run and of the session is what Windows recorded, and without that, that it is not known:
/// never an ordinary end that nobody has seen, and never an error that atc caused itself.
#[test]
fn a_zero_is_told_only_of_a_program_that_ended_with_it() {
    let exited = |exit_code| Event::Exited {
        generation: ExecutionGeneration::FIRST,
        exit_code,
    };
    let unknown = Event::ExitUnknown {
        generation: ExecutionGeneration::FIRST,
    };
    type End = fn(&Host, &mut Program);
    let runs: End = |_, _| {};
    let is_cleaned_up: End = |host, program| {
        let job = host.job.as_ref().unwrap();
        assert_eq!(job.end(&|| Ok(true), WAIT), Ending::Confirmed);
        assert!(program.has_ended());
    };
    let crashed = i64::from(CRASHED.cast_signed());
    let error = |exit_code| EndKind::RuntimeError { exit_code };
    let cases: [(&str, End, i64, bool, Event, EndKind); 7] = [
        (
            "it crashed",
            |_, program| program.exit(CRASHED),
            0,
            true,
            exited(crashed),
            error(crashed),
        ),
        (
            "it ended with 0",
            |_, program| program.exit(0),
            0,
            true,
            exited(0),
            EndKind::Finished,
        ),
        (
            "it still runs",
            runs,
            0,
            true,
            unknown.clone(),
            EndKind::Unidentified,
        ),
        (
            "the host cleaned up",
            is_cleaned_up,
            0,
            true,
            unknown.clone(),
            EndKind::Unidentified,
        ),
        // Any other code is that of the program: GDB does not make one up.
        (
            "it ended with 1",
            |_, program| program.exit(1),
            1,
            true,
            exited(1),
            error(1),
        ),
        // What the editor is not certain of counts as little as before, and a 0 is not shown.
        (
            "it ended with 0, or was ended",
            |_, program| program.exit(0),
            0,
            false,
            unknown,
            EndKind::Unidentified,
        ),
        (
            "it ended with 7, or was ended",
            |_, program| program.exit(7),
            7,
            false,
            exited(7),
            EndKind::Unidentified,
        ),
    ];
    let _quiet = quiet();
    for (what, end, exit_code, certain, told, kind) in cases {
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let mut host = fixture.host(1);
        let mut program = fixture.run(&mut host, 1);
        end(&host, &mut program);
        fixture.notices += 1;
        let event = EditorEvent::Exited {
            restarts: 0,
            exit_code,
        };
        fixture.publish_notice(fixture.notices, 1, event, certain);
        fixture.until_removed(fixture.notices);
        fixture.notice(1, EditorEvent::Disconnecting);
        host.end(&fixture, AdapterEnd::Exited { code: 0 });
        let expected = Completion {
            reason: EndReason::Finished,
            kind,
            reclaim: Reclaim::Reclaimed,
        };
        assert_eq!(fixture.ends(), (vec![told], expected), "{what}");
        assert!(program.has_ended());
        fixture.assert_everything_is_removed();
    }
}

/// When the notice of the end of the first run is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstEnd {
    BeforeTheRestart,
    OnceTheNextRunStarted,
    WithTheNextEnd,
}

/// A crash, a Restart, and an ordinary end, and the other way round: each end is told with the exit
/// code of its own run, and only the last run tells how the session ended, however late the notice
/// of the first one comes. GDB tells 0 every time.
#[test]
fn a_restart_never_mixes_up_the_exit_codes_of_two_runs() {
    let _quiet = quiet();
    let zero = || EditorEvent::Exited {
        restarts: 0,
        exit_code: 0,
    };
    for codes in [[CRASHED, 0], [0, CRASHED]] {
        for first_end in [
            FirstEnd::BeforeTheRestart,
            FirstEnd::OnceTheNextRunStarted,
            FirstEnd::WithTheNextEnd,
        ] {
            let mut fixture = Fixture::new(limits());
            fixture.claim();
            let mut host = fixture.host(1);
            let mut program = fixture.run(&mut host, 1);
            program.exit(codes[0]);
            if first_end == FirstEnd::BeforeTheRestart {
                fixture.certain_notice(1, zero());
            }
            fixture.notice(1, EditorEvent::RestartRequested { restarts: 0 });
            host.end(&fixture, AdapterEnd::Exited { code: 0 });

            let mut host = fixture.host(2);
            let mut program = fixture.run(&mut host, 2);
            if first_end == FirstEnd::OnceTheNextRunStarted {
                fixture.certain_notice(1, zero());
            }
            program.exit(codes[1]);
            if first_end == FirstEnd::WithTheNextEnd {
                // Nobody looks at the second one before the first one is there.
                let number = fixture.notices + 1;
                fixture.notices += 2;
                fixture.publish_notice(number + 1, 2, zero(), true);
                fixture.publish_notice(number, 1, zero(), true);
                fixture.until_removed(number + 1);
            } else {
                fixture.certain_notice(2, zero());
            }
            fixture.notice(2, EditorEvent::Disconnecting);
            host.end(&fixture, AdapterEnd::Exited { code: 0 });

            let [before, last] = codes.map(|code| i64::from(code.cast_signed()));
            let mut told = vec![Event::Exited {
                generation: ExecutionGeneration(2),
                exit_code: last,
            }];
            // Once the run is replaced, nobody is told how it ended.
            if first_end == FirstEnd::BeforeTheRestart {
                let first = Event::Exited {
                    generation: ExecutionGeneration(1),
                    exit_code: before,
                };
                told.insert(0, first);
            }
            let kind = match last {
                0 => EndKind::Finished,
                exit_code => EndKind::RuntimeError { exit_code },
            };
            let expected = Completion {
                reason: EndReason::Finished,
                kind,
                reclaim: Reclaim::Reclaimed,
            };
            let found = fixture.ends();
            assert_eq!(found, (told, expected), "{codes:x?} {first_end:?}");
        }
    }
}

/// The debugger is still there then, which can take long to end.
#[test]
fn a_stop_in_the_editor_is_told_before_the_debugger_ends() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let _program = fixture.run(&mut host, 1);
    fixture.certain_notice(1, EditorEvent::Disconnecting);
    until("the Stop", || {
        let event = fixture.handle.next_event(Duration::from_millis(10))?;
        assert!(!matches!(event, Event::Completed(_)), "{event:?}");
        (event == Event::StoppedInEditor).then_some(())
    });
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    assert_eq!(fixture.completion().kind, EndKind::StoppedInEditor);
}

/// The hook fails and the user stops the session at about the same moment. The real files are read in
/// one look, which cannot tell the order: only what the extension says of it does, or that no Stop
/// was there yet when the failure had been read.
#[test]
fn a_failed_start_is_told_from_a_stop_only_if_the_order_is_known() {
    // What the hook and the editor write, in this order, and whether that is there before the look
    // or comes after its first look at the notices.
    let notice = |certain, launch_failed, event| EditorNotice {
        start: EditorStart(1),
        certain,
        launch_failed,
        event,
    };
    let stop = |certain, failed| vec![notice(certain, failed, EditorEvent::Disconnecting)];
    let exited = EditorEvent::Exited {
        restarts: 0,
        exit_code: 1,
    };
    let after_exit = [vec![notice(true, false, exited)], stop(false, false)].concat();
    let unknown = EndKind::Unidentified;
    for (notices, failure_first, kind) in [
        (stop(true, false), true, unknown),
        (stop(true, false), false, unknown),
        (stop(false, false), true, unknown),
        (stop(false, true), true, EndKind::StartFailed),
        // The program had ended before the Stop, which the order of the notices tells.
        (after_exit, true, EndKind::StartFailed),
        // The Stop is written only after the look that found the failure.
        (Vec::new(), true, EndKind::StartFailed),
    ] {
        for late in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp.path().join("state"));
            let account = standard();
            let (id, directory, locks) = create(&store, &account).unwrap();
            prepare_files(&store, &id, &directory, &temp.path().join("contest"));
            let files = SessionDir::open(&store.sessions, &id).unwrap();
            let prepared = Prepared {
                launch: Launch {
                    adapter: AdapterKind::Gdb,
                    files: HeldFiles::open(&directory).unwrap(),
                },
                windows: State::new(&directory).unwrap(),
                store,
                id: id.clone(),
                directory,
                locks,
                case: tests_support::case(),
            };
            let (_, commands) = mpsc::channel();
            let mut owner = Owner::new(
                prepared,
                Publisher {
                    shared: Arc::new(Shared::default()),
                    wake: None,
                },
                commands,
                Arc::new(Outputs::default()),
                Arc::new(ValueStore::default()),
                limits(),
            );

            let claim = Claim {
                session: id.clone(),
                instance: INSTANCE.parse().unwrap(),
            };
            files.root.publish(CLAIM, &claim).unwrap();
            let adapter = AdapterInstanceId(1);
            let _lock = FileLock::create(&files.adapters.file(&bridge::adapter_lock(adapter)));
            let started = HostStarted {
                started: AdapterStarted {
                    protocol: PROTOCOL,
                    adapter,
                    nonce: Nonce::random().unwrap(),
                    start: EditorStart(1),
                },
                account,
            };
            let name = numbered(1, "started");
            files.adapters.publish(&name, &started).unwrap();
            let request = GenerationRequest {
                session: id.clone(),
                adapter,
                adapter_nonce: started.started.nonce.clone(),
                generation: ExecutionGeneration::FIRST,
                nonce: Nonce::random().unwrap(),
            };
            let name = numbered(1, "request");
            files.generations.publish(&name, &request).unwrap();
            until("the answer", || {
                assert_eq!(owner.look(), None);
                let ready = files.generations.read::<Ready>(&numbered(1, "ready"));
                ready.unwrap()
            });

            let failed = Failed {
                nonce: request.nonce.clone(),
                message: "no such file".into(),
                launched: false,
                process: None,
                pid: None,
            };
            let fail = || {
                let name = numbered(1, "failed");
                files.generations.publish(&name, &failed).unwrap();
            };
            let mut write = || {
                if failure_first {
                    fail();
                }
                for (index, notice) in notices.iter().enumerate() {
                    let name = format!("{}.json", index + 1);
                    files.status.publish(&name, notice).unwrap();
                }
                if !failure_first {
                    fail();
                }
            };
            let mut inputs = VecDeque::new();
            if late {
                owner.collect(&mut inputs, &mut write).unwrap();
            } else {
                write();
                owner.collect(&mut inputs, &mut || {}).unwrap();
            }
            inputs.push_back(Input::AdapterFinished {
                adapter: AdapterInstanceId(1),
                end: Some(AdapterEnd::Exited { code: 0 }),
            });
            let mut ended = None;
            for input in inputs {
                for action in owner.state.handle(input, Instant::now()) {
                    if let Action::Finish(end) = action {
                        ended = Some(end);
                    }
                }
            }
            let ended = ended.expect("the session ended");
            let case = format!("{notices:?}, failure first: {failure_first}, late: {late}");
            assert_eq!(ended.kind, kind, "{case}");
            // What is shown does not depend on it.
            let reason = EndReason::LaunchFailed("no such file".into());
            assert_eq!(ended.reason, reason, "{case}");
        }
    }
}

/// The case is there from the publication on, also after the end, and a read of the source that never
/// ends holds up neither the end nor the drop of the handle.
#[test]
fn a_published_session_has_its_case_and_waits_for_no_read_of_its_source() {
    let fixture = Fixture::new(limits());
    assert_eq!(tests_support::published(&fixture.handle), Ok(Vec::new()));
    tests_support::has_its_case_and_reads_its_source(&fixture.handle);
    let (keep, blocked) = mpsc::channel::<()>();
    let read = read_with(move || {
        let _ = blocked.recv();
        SourceContent::Missing
    });
    fixture.handle.end_handle().end();
    assert_eq!(fixture.completion().reason, EndReason::Requested);
    assert!(fixture.handle.case().is_some());
    drop(fixture);
    assert_eq!(read.try_recv(), Err(mpsc::TryRecvError::Empty));
    drop(keep);
}

/// Two sessions of one state directory have the same generation numbers, but nothing of one is
/// told through the handle of the other.
#[test]
fn the_output_of_an_earlier_session_is_not_taken_for_that_of_the_next_one() {
    let _quiet = quiet();
    let temp = tempfile::tempdir().unwrap();
    let mut fixtures = Vec::new();
    for text in ["first", "second"] {
        let mut fixture = Fixture::in_state(&temp.path().join("state"), limits());
        fixture.claim();
        let mut host = fixture.host(1);
        assert_eq!(fixture.output(1, Stream::Stdout), None, "{text}");
        let mut program = fixture.run(&mut host, 1);
        program.write(Stream::Stdout, text);
        fixture.wait_for_output(1, Stream::Stdout, format!("{text}\n").as_bytes());
        fixture.notice(1, EditorEvent::Disconnecting);
        host.end(&fixture, AdapterEnd::Exited { code: 0 });
        assert_eq!(fixture.completion().reclaim, Reclaim::Reclaimed);
        fixtures.push(fixture);
    }
    for (fixture, text) in fixtures.iter().zip(["first\n", "second\n"]) {
        assert_eq!(fixture.output(1, Stream::Stdout).unwrap(), text.as_bytes());
    }
}

/// A Stop that the editor carries out, and an end without the editor. Both go the same way after
/// GDB told that the program ended, while it still runs: nothing waits for an exit code.
#[test]
fn a_session_that_atc_ends_is_ended_with_or_without_the_editor() {
    let _quiet = quiet();
    for (force, let_go) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let mut host = fixture.host(1);
        let program = fixture.run(&mut host, 1);
        if let_go {
            let zero = EditorEvent::Exited {
                restarts: 0,
                exit_code: 0,
            };
            fixture.certain_notice(1, zero);
            assert!(!program.has_ended());
        }
        let end = fixture.handle.end_handle();
        if force {
            end.force();
            // Without the editor, the host ends its adapter once the owner lock is free.
            until("the lock of the owner to be released", || {
                fixture.owner_lock_is_free().then_some(())
            });
            host.end(
                &fixture,
                AdapterEnd::Stopped {
                    cause: StopCause::OwnerGone,
                },
            );
        } else {
            end.end();
            until("the request to stop", || {
                fixture.files().root.contains(STOP).unwrap().then_some(())
            });
            fixture.notice(1, EditorEvent::Disconnecting);
            host.end(&fixture, AdapterEnd::Exited { code: 0 });
        }
        let completion = fixture.completion();
        assert_eq!(completion.reason, EndReason::Requested, "force: {force}");
        assert_eq!(completion.kind, EndKind::EndedByCaller, "force: {force}");
        assert_eq!(completion.reclaim, Reclaim::Reclaimed, "force: {force}");
        assert!(program.has_ended());
        fixture.assert_everything_is_removed();
    }
}

// ---------------------------------------------------------------------------------------------
// What is refused.

/// C-2 and N-2: the next run waits for the proof that the run before has ended, within the one
/// deadline of the replacement. A host before it that has not ended by then keeps it from starting:
/// the session ends, and the job before is ended and proved with the session once that host is
/// gone. A host that is still there at the end keeps the session unconfirmed, and no new session
/// starts while that is so.
#[test]
fn a_next_run_waits_for_the_proof_of_the_run_before_within_one_deadline() {
    let _quiet = quiet();
    for host_stays in [false, true] {
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let mut first = fixture.host(1);
        let program = fixture.run(&mut first, 1);
        fixture.notice(1, EditorEvent::RestartRequested { restarts: 0 });
        let mut second = fixture.host(2);
        let nonce = fixture.request(&second, 2);
        // The host before keeps its lock beyond the deadline of the replacement.
        let refused = fixture.refusal(2);
        assert!(refused.contains("not confirmed to have ended"), "{refused}");
        assert!(refused.contains("has not ended"), "{refused}");
        assert_eq!(fixture.read::<Ready>(2, "ready").nonce, nonce);
        // The next host gives up, as a refused one does.
        second.vanish();
        let started = Instant::now();
        if !host_stays {
            first.vanish();
        }
        let completion = fixture.completion();
        assert!(
            matches!(&completion.reason, EndReason::LaunchFailed(message)
                if message.contains("not confirmed to have ended")),
            "{completion:?}"
        );
        if host_stays {
            let Reclaim::Unconfirmed { directory, detail } = &completion.reclaim else {
                panic!("{completion:?}");
            };
            assert!(
                detail.contains("the host of adapter 1 has not ended"),
                "{detail}"
            );
            assert!(directory.is_some());
            assert!(started.elapsed() < WAIT);
            fixture.assert_kept();
            // A later atc finds the host still there, and later nothing that proves the end.
            let store = fixture.store();
            let limit = Duration::from_millis(200);
            let account = standard();
            let busy = begin(&store, &account, limit, &|| false, &mut |_| {}).unwrap_err();
            assert!(busy.to_string().contains("has not ended yet"), "{busy}");
            first.vanish();
            let busy = begin(&store, &account, limit, &|| false, &mut |_| {}).unwrap_err();
            assert!(
                busy.to_string().contains("not confirmed to have ended"),
                "{busy}"
            );
            assert!(!busy.to_string().contains("estart"), "{busy}");
            fixture.assert_kept();
        } else {
            assert_eq!(completion.reclaim, Reclaim::Reclaimed);
            fixture.assert_everything_is_removed();
        }
        assert!(program.has_ended());
    }
}

/// Failures before the permission, before the program is created, and before it may run: nothing
/// starts, and every job that was made is proved to be empty at the end.
#[test]
fn failures_before_a_run_starts_leave_nothing() {
    let _quiet = quiet();
    // Before the permission: the host runs with other rights than the session (S-9).
    let fixture = Fixture::new(limits());
    fixture.claim();
    let other = changed(&fixture.account, |value| value["logon"] = json!(1));
    let mut host = fixture.host_as(1, &other);
    fixture.request(&host, 1);
    let refused = fixture.refusal(1);
    assert!(refused.contains("different rights"), "{refused}");
    // A host that was refused ends: until then, it keeps the session from being moved away.
    host.vanish();
    let completion = fixture.completion();
    assert!(
        matches!(completion.reason, EndReason::LaunchFailed(_)),
        "{completion:?}"
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(
        Job::open(&job_name(&fixture.id, host.adapter))
            .unwrap()
            .is_none()
    );
    fixture.assert_everything_is_removed();

    // Before the permission: the session and its host run elevated, alike, which has not been
    // verified (S-9). Nothing is permitted, not only nothing proved later.
    let account = elevated(&standard());
    let fixture = Fixture::with(limits(), account.clone());
    fixture.claim();
    let mut host = fixture.host_as(1, &account);
    fixture.request(&host, 1);
    let refused = fixture.refusal(1);
    assert!(refused.contains("administrator"), "{refused}");
    host.vanish();
    let completion = fixture.completion();
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(
        Job::open(&job_name(&fixture.id, host.adapter))
            .unwrap()
            .is_none()
    );
    fixture.assert_everything_is_removed();

    // Before the program is created: the hook gave up.
    let fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let nonce = fixture.request(&host, 1);
    fixture.granted(&mut host, 1, &nonce);
    fixture.publish(
        1,
        "failed",
        &Failed {
            nonce: nonce.clone(),
            message: "the debugger could not start the program".into(),
            launched: false,
            process: None,
            pid: None,
        },
    );
    host.vanish();
    let completion = fixture.completion();
    assert_eq!(
        completion.reason,
        EndReason::LaunchFailed("the debugger could not start the program".into())
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    fixture.assert_everything_is_removed();

    // Before it may run: the program that was recorded is not in the job, or the streams were
    // opened by a process outside it. It is never let run.
    for outside in ["program", "streams"] {
        let fixture = Fixture::new(limits());
        fixture.claim();
        let mut host = fixture.host(1);
        let nonce = fixture.request(&host, 1);
        fixture.granted(&mut host, 1, &nonce);
        let mut program = Program::start(host.job.as_ref().unwrap());
        // A process of this user that runs outside the job.
        let mut stranger = idle_program().spawn().unwrap();
        let (recorded, _pipes) = match outside {
            "program" => {
                program.tell(&format!("open {}", fixture.id));
                let stranger = Process::with_number(stranger.id() as i32).unwrap().unwrap();
                (stranger.id(), None)
            }
            _ => {
                // This test process opens the streams itself.
                let pipes = [Stream::Stdout, Stream::Stderr].map(|stream| {
                    OpenOptions::new()
                        .write(true)
                        .open(pipe_name(&fixture.id, stream))
                        .unwrap()
                });
                (program.member.process.id(), Some(pipes))
            }
        };
        fixture.publish(
            1,
            "launched",
            &Launched {
                nonce: nonce.clone(),
                process: recorded,
            },
        );
        let go = fixture.read::<Go>(1, "go");
        assert!(!go.proceed, "{outside}: {go:?}");
        host.vanish();
        drop(_pipes);
        let completion = fixture.completion();
        assert!(
            matches!(&completion.reason, EndReason::LaunchFailed(message)
                if message.contains("not in the job of its debug adapter")),
            "{outside}: {completion:?}"
        );
        assert_eq!(completion.reclaim, Reclaim::Reclaimed, "{outside}");
        assert!(program.has_ended());
        let _ = stranger.kill();
        let _ = stranger.wait();
        fixture.assert_everything_is_removed();
    }
}

/// M20 of DBG1_WC3_DESIGN.md 21.7.2: a stream counts as opened by the job only if the process that
/// the system names for it is known, is in the job, and had started by the time that the reader saw
/// the connection, on each of the two streams. A process that started later only took the number of
/// the one that connected, even if it is in the job. Numbers are not reused on purpose here: the
/// reader is made to see the connection an hour before it came, which puts the start of the real
/// writer, a member of the job, after it. Nothing is let run then, and the job is proved empty.
#[test]
fn a_stream_counts_only_for_a_known_member_that_had_started_when_it_connected() {
    let _quiet = quiet();
    // As it always is: the program of the job opened both streams after it started.
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let mut program = fixture.run(&mut host, 1);
    program.write(Stream::Stderr, "let run");
    fixture.wait_for_output(1, Stream::Stderr, b"let run\n");
    fixture.notice(1, EditorEvent::Disconnecting);
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    assert_eq!(fixture.completion().reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended());
    fixture.assert_everything_is_removed();

    let an_hour = Duration::from_secs(3600);
    for stream in [Stream::Stdout, Stream::Stderr] {
        let name = match stream {
            Stream::Stdout => "standard output",
            Stream::Stderr => "standard error",
        };
        for (observed, why) in [
            (Observed::Earlier(an_hour), "but it started after that"),
            (Observed::Unknown, "cannot be told"),
        ] {
            let case = format!("{name}, {observed:?}");
            let fixture = Fixture::new(limits());
            observe(pipe_name(&fixture.id, stream), observed);
            fixture.claim();
            let mut host = fixture.host(1);
            let nonce = fixture.request(&host, 1);
            fixture.granted(&mut host, 1, &nonce);
            let program = fixture.start(&host, 1, &nonce);
            let go = fixture.read::<Go>(1, "go");
            assert!(!go.proceed, "{case}: {go:?}");
            host.vanish();
            let completion = fixture.completion();
            assert!(
                matches!(&completion.reason, EndReason::LaunchFailed(message)
                    if message.contains(name) && message.contains(why)),
                "{case}: {completion:?}"
            );
            assert_eq!(completion.reclaim, Reclaim::Reclaimed, "{case}");
            assert!(program.has_ended(), "{case}");
            fixture.assert_everything_is_removed();
        }
    }
}

/// The pipes of the variables: somebody else had their names before the run, opened them first, wrote
/// what GDB never writes, or nobody opened them. Whatever becomes of them, every run is permitted,
/// is followed by the next one, and is proved to have ended as without them. In the last run the program
/// of the job opens them, as GDB does, and gets what the front end showed before.
#[test]
fn what_becomes_of_the_variables_changes_nothing_of_a_run() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    let id = fixture.id.clone();
    let names = |number| Names::new(&id, ExecutionGeneration(number));
    let open = |number| {
        let names = names(number);
        let values = OpenOptions::new().write(true).open(names.values);
        (File::open(names.view).unwrap(), values.unwrap())
    };
    let status = |fixture: &Fixture, number| {
        let snapshot = fixture.handle.values()?;
        (snapshot.generation == ExecutionGeneration(number)).then_some(snapshot.status)
    };
    let unavailable = |fixture: &Fixture, number| {
        until("the end of the variables", || {
            (status(fixture, number)? == ValuesStatus::Unavailable).then_some(())
        });
    };
    let view = ValuesView {
        is_visible: true,
        size: ViewSize::of_area(60),
        ..ValuesView::default()
    };
    fixture.handle.show_values(view);
    assert!(fixture.handle.values().is_none());
    // The names of the first run are taken.
    let elsewhere = Arc::new(ValueStore::default());
    let feed = elsewhere.begin(ExecutionGeneration(1), Instant::now());
    let taken = ValuesPipes::create(&names(1), feed).unwrap();
    fixture.claim();

    let mut earlier: Option<(Host, Program)> = None;
    let mut held = Vec::new();
    for number in 1..=5 {
        if let Some((host, program)) = earlier.take() {
            fixture.notice(number - 1, EditorEvent::RestartRequested { restarts: 0 });
            host.end(&fixture, AdapterEnd::Exited { code: 0 });
            held.push(program);
        }
        let mut host = fixture.host(number);
        let mut program = fixture.run(&mut host, number);
        assert!(held.iter().all(Program::has_ended), "run {number}");
        match number {
            1 => unavailable(&fixture, 1),
            // This test is not in the job.
            2 => {
                let (mut view, _values) = open(2);
                unavailable(&fixture, 2);
                let mut heard = Vec::new();
                let _ = view.read_to_end(&mut heard);
                assert_eq!(heard, b"");
            }
            3 => {
                program.tell(&format!("values {id} 3"));
                program.tell("tell nothing");
                unavailable(&fixture, 3);
            }
            4 => assert_eq!(status(&fixture, 4), Some(ValuesStatus::Connecting)),
            _ => {
                program.tell(&format!("values {id} 5"));
                program.member.tell("view");
                let view = program.member.expect("program view");
                assert!(view.contains("\"visible\":true"), "{view}");
                program.member.expect("program done");
                program.tell("tell {\"stopped\":1}");
                until("the stop", || {
                    matches!(status(&fixture, 5)?, ValuesStatus::Stopped(_)).then_some(())
                });
            }
        }
        // The streams of the program are as ever.
        program.write(Stream::Stdout, "still there");
        fixture.wait_for_output(number, Stream::Stdout, b"still there\n");
        earlier = Some((host, program));
    }
    let (host, program) = earlier.unwrap();
    fixture.notice(5, EditorEvent::Disconnecting);
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished);
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended());
    assert!(fixture.handle.values().is_none());
    fixture.assert_everything_is_removed();
    drop(taken);
}

/// S-9: only the ordinary rights of a user take part, and the editor must run like atc. An
/// elevated configuration is refused before anything is started, and when the editor checks.
#[test]
fn other_rights_and_elevated_configurations_are_refused_before_anything_starts() {
    let account = standard();
    let refused = supported(Ok(elevated(&account))).unwrap_err();
    assert!(
        matches!(&refused, DebuggerError::Unsupported(message) if message.contains("administrator")),
        "{refused:?}"
    );
    let unreadable = supported(Err(io::Error::other("no token")));
    assert!(matches!(unreadable, Err(DebuggerError::Unsupported(_))));
    assert_eq!(supported(Ok(account.clone())).unwrap(), account);

    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let check = |recorded: &Account, editor: io::Result<Account>| {
        let (_, directory, _locks) = create(&store, recorded).unwrap();
        check_account(&directory, editor)
    };
    assert_eq!(check(&account, Ok(account.clone())), Ok(()));
    let other = changed(&account, |value| value["logon"] = json!(1));
    let refused = check(&account, Ok(other)).unwrap_err();
    assert!(refused.contains("different rights"), "{refused}");
    let refused = check(&account, Ok(elevated(&account))).unwrap_err();
    assert!(refused.contains("different rights"), "{refused}");
    let refused = check(&elevated(&account), Ok(elevated(&account))).unwrap_err();
    assert!(refused.contains("administrator"), "{refused}");
    let refused = check(&account, Err(io::Error::other("no token"))).unwrap_err();
    assert!(refused.contains("cannot be read"), "{refused}");
}

// ---------------------------------------------------------------------------------------------
// Hosts and notices.

/// L-4 and N-3: a number that a host took without registering is given up once a later host has
/// registered, so the later one is read. A host that still holds its number is waited for, and
/// takes its place once it registers.
#[test]
fn a_number_that_its_host_left_is_given_up_but_a_late_host_is_waited_for() {
    let _quiet = quiet();
    let fixture = Fixture::new(limits());
    fixture.claim();
    let mut gone = fixture.unseen_host(1);
    gone.vanish();
    let mut host = fixture.host(2);
    let program = fixture.run(&mut host, 1);
    let skipped = fixture.files().adapters.contains("1.skipped.json").unwrap();
    assert!(skipped);
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended());
    fixture.assert_everything_is_removed();

    let fixture = Fixture::new(limits());
    fixture.claim();
    let late = fixture.unseen_host(1);
    let other = fixture.host(2);
    std::thread::sleep(10 * POLL);
    assert!(!fixture.files().adapters.contains("1.skipped.json").unwrap());
    fixture.register(&late, &fixture.account);
    let mut late = late;
    let program = fixture.run(&mut late, 1);
    // The other one never becomes the current adapter.
    drop(other);
    late.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended());
    fixture.assert_everything_is_removed();
}

/// C-6: the editor that claimed the session is held from the claim on. A host that is gone without a
/// record or a notice went with the editor if the editor has ended by then, and was lost otherwise
/// (DBG1_WC3_DESIGN.md 9.2, rows 5 and 7).
#[test]
fn an_adapter_that_ends_with_its_editor_is_told_from_a_lost_one() {
    let _quiet = quiet();
    for editor_ends in [true, false] {
        let fixture = Fixture::new(limits());
        let mut editor = idle_program().spawn().unwrap();
        let registration = EditorRegistration {
            protocol: PROTOCOL,
            instance: INSTANCE.parse().unwrap(),
            version: "test".into(),
            pid: editor.id() as i32,
            workspace_folders: Vec::new(),
        };
        fixture
            .store()
            .editors
            .publish(&format!("{INSTANCE}.json"), &registration)
            .unwrap();
        fixture.claim();
        let mut host = fixture.host(1);
        let program = fixture.run(&mut host, 1);
        if editor_ends {
            editor.kill().unwrap();
            editor.wait().unwrap();
        }
        host.vanish();
        let completion = fixture.completion();
        let expected = if editor_ends {
            EndReason::EditorGone
        } else {
            EndReason::HostLost
        };
        assert_eq!(completion.reason, expected);
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        assert!(program.has_ended());
        fixture.assert_everything_is_removed();
        let _ = editor.kill();
        let _ = editor.wait();
    }
}

/// A notice that cannot be read for a moment is read later, not lost: the Stop that it announces
/// still explains the end of the adapter.
///
/// The owner reads all the time, so a notice that is opened after it was published may be read, or
/// gone, by then. But notices are read in order (`NoticeReader`): nobody touches the second one
/// while the first one is missing. So the second one is made unreadable first, and then the first
/// one is published. The look that reads that goes on to the second one before anything is done
/// about either, so once the owner tells of the first one, it has tried to read the second one.
#[test]
fn a_notice_that_cannot_be_read_for_a_moment_is_not_lost() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE;

    let _quiet = quiet();
    let fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let _program = fixture.run(&mut host, 1);
    fixture.numbered_notice(2, 1, EditorEvent::Disconnecting);
    let path = fixture.files().status.file("2.json");
    // It can be removed meanwhile, so an owner that gave it up would lose it here and now.
    let kept = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_DELETE)
        .open(&path)
        .unwrap();
    // The program ended by itself. That alone does not explain the end of the adapter.
    let exited = EditorEvent::Exited {
        restarts: 0,
        exit_code: 3,
    };
    fixture.numbered_notice(1, 1, exited);
    until("the owner to tell of the first notice", || {
        match fixture.handle.next_event(Duration::from_millis(10))? {
            Event::Exited { exit_code: 3, .. } => Some(()),
            Event::Completed(completion) => panic!("{completion:?}"),
            _ => None,
        }
    });
    assert!(path.exists());
    drop(kept);
    until("the notice to be read", || (!path.exists()).then_some(()));
    // Without a record: only the notice tells that the editor ended it.
    host.vanish();
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
}

/// DBG1_WB_REVIEW_R2.md 2.4: Restarts that come faster than hosts are seen are all kept, however
/// many are read at once, and the last adapter runs.
#[test]
fn many_restarts_at_once_are_all_kept() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut first = fixture.host(1);
    let program = fixture.run(&mut first, 1);
    let restarts = 5;
    let mut hosts = Vec::new();
    for number in 2..=restarts + 1 {
        hosts.push(fixture.host(number));
    }
    for start in 1..=restarts {
        fixture.notice(start, EditorEvent::RestartRequested { restarts: 0 });
    }
    first.end(&fixture, AdapterEnd::Exited { code: 0 });
    let mut last = hosts.pop().unwrap();
    for host in hosts {
        host.end(&fixture, AdapterEnd::Exited { code: 0 });
    }
    let next = fixture.run(&mut last, 2);
    assert!(program.has_ended());
    fixture.notice(restarts + 1, EditorEvent::Disconnecting);
    last.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(next.has_ended());
    fixture.assert_everything_is_removed();
}

/// Opens a file as the C runtime and Python do: others can read and write it, but nobody can
/// remove it (32).
fn unremovable(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_WRITE;

    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
        .unwrap()
}

impl Fixture {
    /// Publishes these notices so that the owner reads them in one look, the first one only after
    /// the others are there: nobody touches a notice while the one before it is missing (as in
    /// `a_notice_that_cannot_be_read_for_a_moment_is_not_lost`). Those in `kept` cannot be removed
    /// while the result lives, so the owner reads them before it can remove them.
    fn notices_at_once(&mut self, notices: &[(u32, EditorEvent)], kept: &[u32]) -> Vec<File> {
        let first = self.notices + 1;
        self.notices += notices.len() as u32;
        let mut held = Vec::new();
        for (number, (start, event)) in (first..).zip(notices).skip(1) {
            self.numbered_notice(number, *start, event.clone());
            if kept.contains(&number) {
                held.push(unremovable(
                    &self.files().status.file(&format!("{number}.json")),
                ));
            }
        }
        self.numbered_notice(first, notices[0].0, notices[0].1.clone());
        held
    }

    fn until_removed(&self, notice: u32) {
        let path = self.files().status.file(&format!("{notice}.json"));
        until("the notice to be read", || (!path.exists()).then_some(()));
    }
}

const EXITED: EditorEvent = EditorEvent::Exited {
    restarts: 0,
    exit_code: 3,
};

/// P-1: a notice that was read but cannot be removed for a moment ends nothing. What was read with
/// it is told, and it counts itself: only the second notice tells that the editor ended the
/// adapter.
#[test]
fn a_notice_that_cannot_be_removed_for_a_moment_ends_nothing() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let _program = fixture.run(&mut host, 1);
    let held = fixture.notices_at_once(&[(1, EXITED), (1, EditorEvent::Disconnecting)], &[2]);
    until("the owner to tell of the first notice", || {
        match fixture.handle.next_event(Duration::from_millis(10))? {
            Event::Exited { exit_code: 3, .. } => Some(()),
            Event::Completed(completion) => panic!("{completion:?}"),
            _ => None,
        }
    });
    // A later look removes it, or the end of the session does if its last try is over by then
    // (the test can be held up for longer than that).
    drop(held);
    // Without a record: only the notice tells that the editor ended it.
    host.vanish();
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    fixture.assert_everything_is_removed();
}

/// P-1: what can never be removed changes what is told of the files, not why the session ended
/// nor that nothing of it runs. A later start removes it.
#[test]
fn a_notice_that_is_never_removed_is_a_warning_about_the_files() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let program = fixture.run(&mut host, 1);
    let held = fixture.notices_at_once(&[(1, EXITED), (1, EditorEvent::Disconnecting)], &[2]);
    host.vanish();
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert!(
        matches!(
            &completion.reclaim,
            Reclaim::ReclaimedWithWarning { zombies: 0, files: Some(message) }
                if message.contains("could not be moved away")
        ),
        "{completion:?}"
    );
    assert!(program.has_ended());
    fixture.assert_kept();
    drop(held);
    let survey = sweep(&fixture.store()).unwrap();
    assert!(survey.obstacle.is_none());
    assert!(survey.notes.is_empty(), "{:?}", survey.notes);
    fixture.assert_everything_is_removed();
}

/// P-1: a Restart and a Stop are acted on while their own notice, or one before them, cannot be
/// removed. A program that comes after the Stop is not let run.
#[test]
fn a_stop_and_a_restart_do_not_wait_for_a_removal() {
    let _quiet = quiet();
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let mut first = fixture.host(1);
    let program = fixture.run(&mut first, 1);
    // The Restart itself, after one that nothing depends on.
    let restart = EditorEvent::RestartRequested { restarts: 0 };
    let held = fixture.notices_at_once(&[(1, EXITED), (1, restart)], &[2]);
    first.end(&fixture, AdapterEnd::Exited { code: 0 });
    let mut second = fixture.host(2);
    let nonce = fixture.request(&second, 2);
    fixture.granted(&mut second, 2, &nonce);
    assert!(program.has_ended());
    // The Stop, after one that cannot be removed. It is read before the program is there.
    let nothing = (1, EXITED);
    let stop = (2, EditorEvent::Disconnecting);
    let also_held = fixture.notices_at_once(&[nothing.clone(), nothing, stop], &[4]);
    fixture.until_removed(5);
    let stopped = fixture.start(&second, 2, &nonce);
    let go = fixture.read::<Go>(2, "go");
    assert!(!go.proceed && go.nonce == nonce, "{go:?}");
    drop((held, also_held));
    second.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(stopped.has_ended());
    fixture.assert_everything_is_removed();
}

// ---------------------------------------------------------------------------------------------
// What is not proved.

/// R2-1: a member that nobody of this user may look at any more, and that does not end when the job
/// is ended, keeps the end unproven. The session is not removed and says so, although a look at the
/// job would find nothing.
#[test]
fn a_member_that_hides_and_does_not_end_keeps_the_session_unconfirmed() {
    let _hiding = hiding();
    let fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let nonce = fixture.request(&host, 1);
    fixture.granted(&mut host, 1, &nonce);
    let mut debugged = Debugged::start(host.job.as_ref().unwrap());
    // Held by the ledger of the owner before it hides.
    std::thread::sleep(10 * POLL);
    restrict(&debugged.child, None);
    let end = fixture.handle.end_handle();
    end.force();
    until("the lock of the owner to be released", || {
        fixture.owner_lock_is_free().then_some(())
    });
    host.vanish();
    let completion = fixture.completion();
    let Reclaim::Unconfirmed { directory, detail } = &completion.reclaim else {
        panic!("{completion:?}");
    };
    assert!(directory.is_some(), "{detail}");
    assert!(detail.contains("was not proved"), "{detail}");
    fixture.assert_kept();
    assert!(!fixture.files().root.contains("reclaimed.json").unwrap());
    debugged.let_end();
}

/// The names and the content of the files of a session that nobody writes to any more.
fn contents(directory: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut directories = vec![directory.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else {
                // A lock that is held cannot be read, and it has no content.
                let content = std::fs::read(&path).unwrap_or_default();
                found.insert(path, content);
            }
        }
    }
    found
}

/// While the end of a session is not confirmed, a start through the handle is refused and leaves
/// the files of that session alone. Once its host proved the end, the next start works.
#[test]
fn a_start_after_an_unconfirmed_end_waits_for_the_confirmation() {
    let _quiet = quiet();
    let fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let program = fixture.run(&mut host, 1);
    fixture.handle.end_handle().force();
    // The host stays, and may still start something as far as the owner can tell.
    let completion = fixture.completion();
    assert!(
        matches!(completion.reclaim, Reclaim::Unconfirmed { .. }),
        "{completion:?}"
    );
    assert!(program.has_ended());
    fixture.assert_kept();

    let start = || {
        let base = fixture.base.clone();
        spawn(
            tests_support::request(),
            None,
            limits(),
            move |_, preparation| {
                let contest = tempfile::tempdir().unwrap();
                let store = store(&base);
                let (id, directory, locks) = begin(
                    &store,
                    &standard(),
                    Duration::ZERO,
                    &|| preparation.is_cancelled(),
                    &mut |_| {},
                )
                .map_err(crate::debugger::owner::Unprepared::nothing)?;
                prepare_files(&store, &id, &directory, contest.path());
                Ok(Prepared {
                    launch: Launch {
                        adapter: AdapterKind::Gdb,
                        files: HeldFiles::open(&directory).unwrap(),
                    },
                    windows: State::new(&directory).unwrap(),
                    store,
                    id,
                    directory,
                    locks,
                    case: tests_support::case(),
                })
            },
        )
        .unwrap()
    };
    let kept = fixture.store().sessions.file(fixture.id.as_str());
    let before = contents(&kept);
    assert!(!before.is_empty());
    let refused = start();
    let error = tests_support::published(&refused).unwrap_err();
    assert!(
        matches!(&error, DebuggerError::Busy(message) if message.contains("has not ended yet")),
        "{error:?}"
    );
    tests_support::has_no_case(&refused);
    assert_eq!(contents(&kept), before);

    host.end_with_proof(&fixture);
    let next = start();
    assert_eq!(tests_support::published(&next), Ok(Vec::new()));
    assert!(!kept.exists(), "the confirmed session stayed");
    next.end_handle().end();
    let completion = until("the end of the next session", || {
        match next.next_event(Duration::from_millis(10)) {
            Some(Event::Completed(completion)) => Some(completion),
            _ => None,
        }
    });
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
}

// ---------------------------------------------------------------------------------------------
// Earlier sessions.

/// C-4, C-5, C-8: a new session removes only the earlier ones that are proved to have stopped, keeps
/// the others without telling to remove them or to restart Windows, and does not start while one of
/// them may still run. What it waits for, it looks at again within the limit.
#[test]
fn only_earlier_sessions_that_are_proved_to_have_stopped_are_removed() {
    let account = standard();
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let fresh = |store: &Store| create(store, &account).unwrap();

    // Nothing was permitted in it, and nobody holds it.
    let (stopped, directory, locks) = fresh(&store);
    drop((directory, locks));
    let (made, directory, locks) =
        begin(&store, &account, Duration::ZERO, &|| false, &mut |_| {}).unwrap();
    assert!(!store.sessions.contains(stopped.as_str()).unwrap());
    drop((directory, locks));

    // A start was permitted in it, and nothing proves the end: kept, and in the way.
    let directory = SessionDir::open(&store.sessions, &made).unwrap();
    permit(&directory, &made, &account);
    drop(directory);
    for _ in 0..2 {
        let busy = begin(&store, &account, Duration::ZERO, &|| false, &mut |_| {}).unwrap_err();
        let message = busy.to_string();
        assert!(matches!(busy, DebuggerError::Busy(_)), "{message}");
        assert!(message.contains("not confirmed to have ended"), "{message}");
        assert!(message.contains("left no result"), "{message}");
        assert!(!message.contains("estart"), "{message}");
        assert!(!message.contains("remove"), "{message}");
        assert!(store.sessions.contains(made.as_str()).unwrap());
    }
    // Its record says nothing that this version knows: kept as it is.
    let directory = SessionDir::open(&store.sessions, &made).unwrap();
    directory.root.remove_file(SESSION).unwrap();
    directory
        .root
        .publish(
            SESSION,
            &json!({"protocol": 1, "session": made, "boot": "x"}),
        )
        .unwrap();
    drop(directory);
    let busy = begin(&store, &account, Duration::ZERO, &|| false, &mut |_| {}).unwrap_err();
    assert!(busy.to_string().contains("leaves its files"), "{busy}");
    assert!(store.sessions.contains(made.as_str()).unwrap());

    // Its owner runs, or its host has not ended yet: looked at again until the limit.
    let temp = tempfile::tempdir().unwrap();
    let store = self::store(temp.path());
    let (owned, directory, locks) = fresh(&store);
    let busy = begin(&store, &account, WAIT, &|| false, &mut |_| {}).unwrap_err();
    assert!(
        busy.to_string()
            .contains("another debug session is running")
    );
    drop((directory, locks));
    let directory = SessionDir::open(&store.sessions, &owned).unwrap();
    permit(&directory, &owned, &account);
    let host = FileLock::take(
        &directory
            .adapters
            .file(&bridge::adapter_lock(AdapterInstanceId(1))),
    )
    .unwrap();
    drop(directory);
    let started = Instant::now();
    let limit = Duration::from_millis(300);
    let mut told = Vec::new();
    let busy = begin(&store, &account, limit, &|| false, &mut |note| {
        told.push(note.to_owned())
    })
    .unwrap_err();
    assert!(started.elapsed() >= limit);
    assert!(busy.to_string().contains("has not ended yet"), "{busy}");
    assert_eq!(told, ["waiting for an earlier debug session to end"]);
    drop(host);

    // Whoever holds the store lock, or keeps it open without sharing it, is waited for, and a
    // cancellation ends the wait.
    use std::os::windows::fs::OpenOptionsExt as _;
    let lock = store.root.file(Store::LOCK);
    let held = FileLock::wait(&lock, WAIT, &|| false).unwrap();
    let asked = std::cell::Cell::new(0);
    let cancel = || {
        asked.set(asked.get() + 1);
        asked.get() > 3
    };
    let cancelled = begin(&store, &account, WAIT, &cancel, &mut |_| {}).unwrap_err();
    assert!(
        matches!(cancelled, DebuggerError::Cancelled),
        "{cancelled:?}"
    );
    drop(held);
    let kept = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&lock)
        .unwrap();
    asked.set(0);
    let cancelled = begin(&store, &account, WAIT, &cancel, &mut |_| {}).unwrap_err();
    assert!(
        matches!(cancelled, DebuggerError::Cancelled),
        "{cancelled:?}"
    );
    drop(kept);
}

/// Records that adapter 1 of `session` registered and was permitted a start in its job, as its
/// owner and host do.
fn permit(directory: &SessionDir, session: &SessionId, account: &Account) {
    let adapter = AdapterInstanceId(1);
    directory
        .adapters
        .create_file(&bridge::adapter_lock(adapter), b"")
        .unwrap();
    let nonce = Nonce::random().unwrap();
    let started = HostStarted {
        started: AdapterStarted {
            protocol: PROTOCOL,
            adapter,
            nonce: nonce.clone(),
            start: EditorStart(1),
        },
        account: account.clone(),
    };
    directory
        .adapters
        .publish(&numbered(1, "started"), &started)
        .unwrap();
    let request = GenerationRequest {
        session: session.clone(),
        adapter,
        adapter_nonce: nonce,
        generation: ExecutionGeneration(1),
        nonce: Nonce::random().unwrap(),
    };
    directory
        .generations
        .publish(&numbered(1, "request"), &request)
        .unwrap();
    let job = job_name(session, adapter);
    crate::debugger::requests::answer(
        directory,
        session,
        RequestNumber(1),
        &request,
        ReadyAnswer::Launch {
            grant: Grant::Job { job },
        },
    )
    .unwrap();
}

/// Records of the session that disappear while it runs: nothing that is left can prove the end, so
/// the session says so, and so do later ones.
#[test]
fn lost_records_never_prove_that_the_processes_ended() {
    let _quiet = quiet();
    let fixture = Fixture::new(limits());
    fixture.claim();
    let mut host = fixture.host(1);
    let program = fixture.run(&mut host, 1);
    fixture
        .files()
        .generations
        .remove_file(&numbered(1, "launched"))
        .unwrap();
    host.end(&fixture, AdapterEnd::Exited { code: 0 });
    let completion = fixture.completion();
    let Reclaim::Unconfirmed { directory, detail } = &completion.reclaim else {
        panic!("{completion:?}");
    };
    assert!(detail.contains("disappeared"), "{detail}");
    assert!(directory.is_some());
    assert!(program.has_ended());
    let lost = fixture.files().root.read::<Lost>(LOST).unwrap().unwrap();
    assert!(lost.detail.contains("disappeared"), "{lost:?}");
    let busy = begin(
        &fixture.store(),
        &standard(),
        Duration::ZERO,
        &|| false,
        &mut |_| {},
    )
    .unwrap_err();
    assert!(busy.to_string().contains("disappeared"), "{busy}");
}

// ---------------------------------------------------------------------------------------------
// The real host, in another process.

/// The host of an adapter, as `atc debugger adapter-host` runs it, with an adapter that is this test
/// program (`program_helper`).
#[test]
#[ignore = "launched as a child process by owner tests"]
fn host_helper() {
    let variable = |name| std::env::var(name).unwrap();
    let base = PathBuf::from(variable(BASE));
    let session = variable(SESSION_ID).parse::<SessionId>().unwrap();
    let adapter = StandIn {
        base: base.clone(),
        work: PathBuf::from(variable(WORK)),
    };
    let served = host::serve(host::Host {
        store: store(&base),
        session: &session,
        instance: &INSTANCE.parse().unwrap(),
        start: EditorStart(1),
        account: Account::current(),
        adapter: &adapter,
        limits: host::Limits::default(),
        reached: &|stage| eprintln!("stage {stage:?}"),
    });
    match served {
        Ok(code) => eprintln!("host ended: ok {code}"),
        Err(error) => eprintln!("host ended: error {error}"),
    }
}

/// What the host of these tests starts in place of GDB.
struct StandIn {
    base: PathBuf,
    work: PathBuf,
}

impl host::Adapter for StandIn {
    fn program(&self, granted: &host::Granted<'_>) -> io::Result<host::Program> {
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::program_helper");
        Ok(host::Program {
            path: std::env::current_exe()?,
            arguments: ["--exact", &test, "--ignored", "--nocapture"]
                .map(OsString::from)
                .to_vec(),
            directory: self.work.clone(),
            environment: vec![
                (BASE.into(), self.base.clone().into()),
                (SESSION_ID.into(), granted.binding.session.as_str().into()),
                (
                    GENERATION.into(),
                    granted.binding.generation.0.to_string().into(),
                ),
                (NONCE.into(), granted.nonce.as_str().into()),
            ],
            held: Vec::new(),
            kept_until_created: Vec::new(),
        })
    }
}

/// The owner of a session in another process, so that it can be ended. It says which session, and
/// ends the session when its standard input ends.
#[test]
#[ignore = "launched as a child process by owner tests"]
fn owner_helper() {
    let base = PathBuf::from(std::env::var(BASE).unwrap());
    let store = store(&base);
    let (id, directory, locks) = create(&store, &Account::current().unwrap()).unwrap();
    prepare_files(&store, &id, &directory, &base.with_file_name("contest"));
    let launch = Launch {
        adapter: AdapterKind::Gdb,
        files: HeldFiles::open(&directory).unwrap(),
    };
    let handle = Owner::spawn(store, id.clone(), directory, locks, launch, limits()).unwrap();
    println!("session {id}");
    let _ = io::stdin().read_to_end(&mut Vec::new());
    drop(handle);
}

/// The lines that `source` gives, as they come.
fn lines(source: impl Read + Send + 'static) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(source).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

/// A process of this test program that plays a part.
struct Part {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<String>,
    errors: Receiver<String>,
}

impl Part {
    fn start(name: &str, variables: &[(&str, &OsString)]) -> Self {
        let mut command = Helper::command(module_path!(), name);
        for (name, value) in variables {
            command.env(name, value);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: lines(child.stdout.take().unwrap()),
            errors: lines(child.stderr.take().unwrap()),
            child,
        }
    }

    fn expect(lines: &Receiver<String>, marker: &str) -> String {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match lines.recv_timeout(left) {
                Ok(line) => line,
                Err(error) => panic!("no {marker:?} ({error:?}) after {seen:?}"),
            };
            if let Some((_, rest)) = line.split_once(marker) {
                return rest.trim().to_owned();
            }
            seen.push(line);
        }
    }

    fn expect_output(&self, marker: &str) -> String {
        Self::expect(&self.output, marker)
    }

    fn expect_error(&self, marker: &str) -> String {
        Self::expect(&self.errors, marker)
    }

    fn tell(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        self.child.wait().unwrap();
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts the host of adapter 1 for the session `id` of `base`.
fn start_host(base: &Path, work: &Path, id: &SessionId) -> Part {
    let base = base.as_os_str().to_owned();
    let work = work.as_os_str().to_owned();
    let id = OsString::from(id.as_str());
    Part::start(
        "host_helper",
        &[(BASE, &base), (WORK, &work), (SESSION_ID, &id)],
    )
}

/// `atc debugger adapter-host` reaches `host::serve`: the real host registers, is permitted a start
/// in the job that the owner made, starts its adapter there, and the owner lets the program run once
/// it found it and its streams in that job. On a runner of the CI, which runs elevated, the start is
/// refused before anything is made (S-9).
#[test]
fn the_real_host_runs_its_adapter_in_the_job_of_the_owner() {
    let _quiet = quiet();
    let mut fixture = Fixture::with(limits(), Account::current().unwrap());
    fixture.claim();
    let mut host = start_host(&fixture.base, &fixture.work, &fixture.id);
    if !runs_standard() {
        let refused = fixture.refusal(1);
        assert!(refused.contains("administrator"), "{refused}");
        assert!(host.expect_error("host ended: ").starts_with("error"));
        let completion = fixture.completion();
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        fixture.assert_everything_is_removed();
        return;
    }
    host.expect_output("program running");
    let program = adapter_process(&fixture, 1);
    host.tell("out from the program");
    fixture.wait_for_output(1, Stream::Stdout, b"from the program\n");
    fixture.notice(1, EditorEvent::Disconnecting);
    host.tell("exit 0");
    assert_eq!(host.expect_error("host ended: "), "ok 0");
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended().unwrap());
    fixture.assert_everything_is_removed();
}

/// The process that the host of `adapter` recorded as its adapter.
fn adapter_process(fixture: &Fixture, adapter: u32) -> Process {
    let recorded = until("the adapter process", || {
        fixture
            .files()
            .adapters
            .read::<AdapterProcess>(&numbered(adapter, "process"))
            .unwrap()
    });
    Process::find(recorded.process).unwrap().unwrap()
}

/// The owner, the host, or both are ended while a program runs. The owner proves the end of a job
/// whose host was lost; a host proves it once its owner is gone, and a later atc takes that; and if
/// both are gone, the job ends with its last handle, but nothing proves that, so the session stays
/// unconfirmed and no new one starts.
#[test]
fn forced_ends_of_the_owner_the_host_or_both_leave_nothing_unknown() {
    let _quiet = quiet();
    if !runs_standard() {
        eprintln!("not tested elevated: no start is permitted there (S-9)");
        return;
    }
    // The host is ended: the owner ends the job and proves it.
    let fixture = Fixture::with(limits(), Account::current().unwrap());
    fixture.claim();
    let mut host = start_host(&fixture.base, &fixture.work, &fixture.id);
    host.expect_output("program running");
    let program = adapter_process(&fixture, 1);
    host.kill();
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::HostLost, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(program.has_ended().unwrap());
    fixture.assert_everything_is_removed();

    for both in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("state");
        let work = temp.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let mut owner = Part::start("owner_helper", &[(BASE, &base.as_os_str().to_owned())]);
        let id = owner
            .expect_output("session ")
            .parse::<SessionId>()
            .unwrap();
        let store = store(&base);
        let directory = SessionDir::open(&store.sessions, &id).unwrap();
        let claim = Claim {
            session: id.clone(),
            instance: INSTANCE.parse().unwrap(),
        };
        directory.root.publish(CLAIM, &claim).unwrap();
        drop(directory);
        let mut host = start_host(&base, &work, &id);
        host.expect_output("program running");
        let recorded = until("the adapter process", || {
            let directory = SessionDir::open(&store.sessions, &id).ok()?;
            directory
                .adapters
                .read::<AdapterProcess>(&numbered(1, "process"))
                .ok()
                .flatten()
        });
        let program = Process::find(recorded.process).unwrap().unwrap();
        if both {
            host.kill();
        }
        owner.kill();
        if !both {
            // The host ends the job once the owner is gone, proves it, and records that.
            assert_eq!(host.expect_error("host ended: "), "ok 1");
        }
        assert!(program.wait(WAIT).unwrap(), "both: {both}");
        let made = begin(
            &store,
            &Account::current().unwrap(),
            WAIT,
            &|| false,
            &mut |_| {},
        );
        if both {
            let busy = made.unwrap_err();
            assert!(
                busy.to_string().contains("not confirmed to have ended"),
                "{busy}"
            );
            assert!(busy.to_string().contains("left no result"), "{busy}");
            assert!(store.sessions.contains(id.as_str()).unwrap());
        } else {
            let (made, directory, locks) = made.unwrap();
            assert_eq!(store.sessions.names().unwrap(), [made.to_string()]);
            drop((directory, locks));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The end of the terminal.

#[path = "owner_windows_closing_tests.rs"]
mod closing;
