//! The host runs in another process of this test program (`host_helper`), as the editor would start
//! it, and starts this test program once more as its adapter (`adapter_helper`). The test plays the
//! owner: it makes the session, the job, and the ledger, and answers the request with the real
//! functions. Where a test stops a host on its way, the host waits at that stage until the test lets
//! it go on, or ends it.

use super::*;
use crate::debugger::bridge::{FileReference, ProcessId, REQUEST, STOP};
use crate::debugger::platform::windows::job::Job;
use crate::debugger::platform::windows::job::tests::restrict;
use crate::debugger::platform::windows::ledger::{Ledger, Proof, Watched};
use crate::debugger::platform::windows::process::tests::give_up_debugging_others;
use crate::debugger::platform::windows::reclaim::{
    self, Earlier, EndOfJob, Recovery, Why, end_generation,
};
use crate::debugger::platform::windows::test_support::{
    Helper, Member, hiding, idle_program, quiet, wait_until,
};
use crate::debugger::requests;
use crate::debugger::store::PrivateDir;
use crate::debugger::types::RequestNumber;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};

const LIMIT: Duration = Duration::from_secs(30);
const INSTANCE: &str = "test-window";

// What the test tells the host that it starts.
const BASE: &str = "ATC_TEST_HOST_BASE";
const SESSION_ID: &str = "ATC_TEST_HOST_SESSION";
/// The stage at which the host waits until the file `GO` exists.
const HOLD: &str = "ATC_TEST_HOST_HOLD";
const GO: &str = "ATC_TEST_HOST_GO";
/// `unreadable`: the host could not read its own account.
const ACCOUNT: &str = "ATC_TEST_HOST_ACCOUNT";
/// How long the host waits for the owner, in milliseconds.
const READY: &str = "ATC_TEST_HOST_READY_MS";
/// `missing`: the adapter is a file that does not exist. `session`: it runs in the session, also
/// named otherwise. `nowhere`: it runs in a directory that does not exist.
const PROGRAM: &str = "ATC_TEST_HOST_PROGRAM";
/// A junction in the temporary directory to the state base.
const JUNCTION: &str = "state through a junction";
/// The working directory of the adapter.
const WORK: &str = "ATC_TEST_HOST_WORK";
/// What the adapter is told of its generation.
const GENERATION: &str = "ATC_TEST_ADAPTER_GENERATION";

/// The stages in the order in which a host reaches them.
const STAGES: [&str; 10] = [
    "Numbered",
    "Registered",
    "Requested",
    "Granted",
    "Created",
    "Recorded",
    "Running",
    "Ending",
    "Settled",
    "Released",
];

fn instance() -> EditorInstanceId {
    INSTANCE.parse().unwrap()
}

fn stage(name: &str) -> usize {
    STAGES.iter().position(|stage| *stage == name).unwrap()
}

/// The adapter of these tests: this test program, which repeats what it reads.
struct StandIn {
    program: Option<String>,
    work: PathBuf,
}

impl Adapter for StandIn {
    fn program(&self, granted: &Granted<'_>) -> io::Result<Program> {
        let (_, module) = module_path!().split_once("::").unwrap();
        let path = match self.program.as_deref() {
            Some("missing") => self.work.join("missing.exe"),
            _ => std::env::current_exe()?,
        };
        let session = granted.directory.root.path();
        let temp = self.work.parent().unwrap();
        let directory = match self.program.as_deref() {
            Some("session") => session.to_path_buf(),
            // The same directory, named otherwise (R-4 of DBG1_WD_REVIEW_R1.md).
            Some("session in other letters") => {
                PathBuf::from(session.to_str().unwrap().to_uppercase()).join("io")
            }
            Some("session through a junction") => temp
                .join(JUNCTION)
                .join(session.strip_prefix(temp.join("state")).unwrap()),
            Some("nowhere") => self.work.join("nowhere"),
            _ => self.work.clone(),
        };
        let test = format!("{module}::adapter_helper");
        Ok(Program {
            path,
            arguments: ["--exact", &test, "--ignored", "--nocapture"]
                .map(OsString::from)
                .to_vec(),
            directory,
            environment: vec![(
                GENERATION.into(),
                granted.binding.generation.0.to_string().into(),
            )],
            held: Vec::new(),
            kept_until_created: Vec::new(),
        })
    }
}

/// Runs one host as the editor would, and says how it ended on its standard error.
#[test]
#[ignore = "launched as a child process by host tests"]
fn host_helper() {
    let variable = |name| std::env::var(name).ok();
    let base = PathBuf::from(variable(BASE).unwrap());
    let session = variable(SESSION_ID).unwrap().parse::<SessionId>().unwrap();
    let hold = variable(HOLD);
    let go = PathBuf::from(variable(GO).unwrap());
    let reached = |stage: Stage| {
        let name = format!("{stage:?}");
        eprintln!("stage {name}");
        if hold.as_deref() == Some(name.as_str()) {
            assert!(wait_until(LIMIT * 2, || go.exists()), "never let go on");
        }
    };
    let account = match variable(ACCOUNT).as_deref() {
        Some("unreadable") => Err(io::Error::other("no token for this test")),
        _ => Account::current(),
    };
    let mut limits = Limits::default();
    if let Some(milliseconds) = variable(READY) {
        limits.ready = Duration::from_millis(milliseconds.parse().unwrap());
    }
    let adapter = StandIn {
        program: variable(PROGRAM),
        work: PathBuf::from(variable(WORK).unwrap()),
    };
    let served = serve(Host {
        store: Store::open_at(&base, &["atc", "debugger"]).unwrap(),
        session: &session,
        instance: &instance(),
        start: EditorStart(1),
        account,
        adapter: &adapter,
        limits,
        reached: &reached,
    });
    match served {
        Ok(code) => eprintln!("host ended: ok {code}"),
        Err(error) => eprintln!("host ended: error {error}"),
    }
}

/// The adapter: says that it runs, repeats every line on both of its outputs, and ends when it is
/// told to or its input ends.
#[test]
#[ignore = "launched as a child process by host tests"]
fn adapter_helper() {
    println!("adapter ready {}", std::env::var(GENERATION).unwrap());
    for line in io::stdin().lines() {
        let line = line.unwrap();
        if let Some(code) = line.strip_prefix("exit ") {
            std::process::exit(code.parse().unwrap());
        }
        println!("echo {line}");
        eprintln!("adapter says {line}");
    }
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

/// What follows `marker` in the next line that has it. Keeps what it reads in `seen`.
fn expect(lines: &Receiver<String>, seen: &mut Vec<String>, marker: &str) -> String {
    let deadline = Instant::now() + LIMIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = match lines.recv_timeout(left) {
            Ok(line) => line,
            Err(error) => panic!("no {marker:?} ({error:?}) after {seen:?}"),
        };
        seen.push(line.clone());
        if let Some((_, rest)) = line.split_once(marker) {
            return rest.trim().to_owned();
        }
    }
}

/// A host that runs in another process.
struct Started {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<String>,
    errors: Receiver<String>,
    shown: Vec<String>,
    said: Vec<String>,
}

impl Started {
    fn spawn(mut command: Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = lines(child.stdout.take().unwrap());
        let errors = lines(child.stderr.take().unwrap());
        Self {
            input: child.stdin.take(),
            child,
            output,
            errors,
            shown: Vec::new(),
            said: Vec::new(),
        }
    }

    /// Writes to the standard input of the host, which the adapter reads.
    fn tell(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    /// From the standard output of the host, which the adapter writes.
    fn expect_output(&mut self, marker: &str) -> String {
        expect(&self.output, &mut self.shown, marker)
    }

    /// From the standard error of the host, which the adapter writes too.
    fn expect(&mut self, marker: &str) -> String {
        expect(&self.errors, &mut self.said, marker)
    }

    /// What `serve` returned.
    fn ended(&mut self) -> Result<u8, String> {
        let ended = self.expect("host ended: ");
        assert!(self.child.wait().unwrap().success());
        match ended.split_once(' ') {
            Some(("ok", code)) => Ok(code.parse().unwrap()),
            Some(("error", message)) => Err(message.to_owned()),
            _ => panic!("{ended}"),
        }
    }

    /// The stages that the host said it reached, so far.
    fn stages(&self) -> Vec<&str> {
        self.said
            .iter()
            .filter_map(|line| line.strip_prefix("stage "))
            .collect()
    }

    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }

    /// Everything on the standard output, once nothing writes it any more.
    fn whole_output(&mut self) -> Vec<String> {
        loop {
            match self.output.recv_timeout(LIMIT) {
                Ok(line) => self.shown.push(line),
                Err(RecvTimeoutError::Disconnected) => return self.shown.clone(),
                Err(RecvTimeoutError::Timeout) => {
                    panic!("the output did not end: {:?}", self.shown)
                }
            }
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A session as its owner makes it, and the owner's side of it.
struct Fixture {
    temp: tempfile::TempDir,
    base: PathBuf,
    store: Store,
    session: SessionId,
    directory: Option<SessionDir>,
    owner: Option<FileLock>,
    account: Account,
    ledger: Ledger,
}

impl Fixture {
    fn new() -> Self {
        Self::changed(|_| {})
    }

    /// With what `change` does to the record of the session.
    fn changed(change: impl FnOnce(&mut serde_json::Value)) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("state");
        let store = Store::open_at(&base, &["atc", "debugger"]).unwrap();
        let session = SessionId::random().unwrap();
        let directory = SessionDir::create(&store.sessions, &session).unwrap();
        let contest = temp.path().join("contest");
        std::fs::create_dir(&contest).unwrap();
        std::fs::create_dir(temp.path().join("work")).unwrap();
        let source = contest.join("A.cpp");
        std::fs::write(&source, "int main() {}\n").unwrap();
        let request = Request {
            protocol: PROTOCOL,
            session: session.clone(),
            name: "A.cpp (Sample 1)".into(),
            language: "cpp".into(),
            adapter: "gdb".into(),
            contest_directory: contest,
            source_sha256: sha256(&source),
            source,
        };
        directory.root.publish(REQUEST, &request).unwrap();
        let claim = Claim {
            session: session.clone(),
            instance: instance(),
        };
        directory.root.publish(CLAIM, &claim).unwrap();
        let account = Account::current().unwrap();
        let mut record = serde_json::to_value(SessionAccount {
            record: SessionRecord {
                protocol: PROTOCOL,
                session: session.clone(),
                boot: boot_session().unwrap(),
            },
            account: account.clone(),
        })
        .unwrap();
        change(&mut record);
        directory.root.publish(SESSION, &record).unwrap();
        directory
            .root
            .create_file(SessionDir::INPUT, b"1 2\n")
            .unwrap();
        // As every session has it; nothing here holds it.
        directory
            .root
            .create_file(SessionDir::FILES_LOCK, b"")
            .unwrap();
        let owner = FileLock::create(&directory.owner_lock()).unwrap();
        Self {
            temp,
            base,
            store,
            session,
            directory: Some(directory),
            owner: Some(owner),
            account,
            ledger: Ledger::start().unwrap(),
        }
    }

    fn dir(&self) -> &SessionDir {
        self.directory.as_ref().unwrap()
    }

    fn start(&self, options: &[(&str, &str)]) -> Started {
        Started::spawn(self.command(options))
    }

    /// A host that the editor starts in `directory`.
    fn start_in(&self, options: &[(&str, &str)], directory: &Path) -> Started {
        let mut command = self.command(options);
        command.current_dir(directory);
        Started::spawn(command)
    }

    fn command(&self, options: &[(&str, &str)]) -> Command {
        let mut command = Helper::command(module_path!(), "host_helper");
        command
            .env(BASE, &self.base)
            .env(SESSION_ID, self.session.as_str())
            .env(GO, self.temp.path().join("go"))
            .env(WORK, self.temp.path().join("work"));
        for (name, value) in options {
            command.env(name, value);
        }
        command
    }

    /// The state base, also through a junction (`JUNCTION`).
    fn make_junction(&self) {
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([self.temp.path().join(JUNCTION), self.base.clone()])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// Lets a host that waits at a stage go on.
    fn go(&self) {
        std::fs::write(self.temp.path().join("go"), "").unwrap();
    }

    /// The owner is gone, as far as the lock tells.
    fn release(&mut self) {
        self.owner = None;
    }

    /// The owner lets go of everything in the session directory.
    fn close(&mut self) {
        self.owner = None;
        self.directory = None;
    }

    fn lock(&self, adapter: u32) -> PathBuf {
        self.dir()
            .adapters
            .file(&bridge::adapter_lock(AdapterInstanceId(adapter)))
    }

    fn wait_for<T: DeserializeOwned>(directory: &PrivateDir, name: &str) -> T {
        let mut found = None;
        let appeared = wait_until(LIMIT, || {
            found = directory.read::<T>(name).unwrap();
            found.is_some()
        });
        assert!(appeared, "no {name}");
        found.unwrap()
    }

    fn request(&self, number: u32) -> GenerationRequest {
        Self::wait_for(&self.dir().generations, &numbered(number, "request"))
    }

    fn started(&self, adapter: u32) -> Option<HostStarted> {
        let name = numbered(adapter, "started");
        self.dir().adapters.read(&name).unwrap()
    }

    fn result(&self, adapter: u32) -> Option<HostResult> {
        self.dir()
            .adapters
            .read(&numbered(adapter, "result"))
            .unwrap()
    }

    fn recorded(&self, adapter: u32) -> Option<ProcessId> {
        let name = numbered(adapter, "process");
        let recorded = self.dir().adapters.read::<AdapterProcess>(&name).unwrap();
        recorded.map(|recorded| recorded.process)
    }

    /// Answers request `number` with `ready`, whatever it says.
    fn publish_ready(&self, number: u32, ready: &impl Serialize) {
        let name = numbered(number, "ready");
        self.dir().generations.publish(&name, ready).unwrap();
    }

    /// Answers request `number` as the owner does.
    fn answer(&self, number: u32, answer: ReadyAnswer) {
        let request = self.request(number);
        let directory = self.dir();
        requests::answer(
            directory,
            &self.session,
            RequestNumber(number),
            &request,
            answer,
        )
        .unwrap();
    }

    /// Makes and watches the job of the adapter that asked with request `number`, as the owner
    /// does before it answers.
    fn make_job(&self, number: u32) -> Watched {
        let request = self.request(number);
        let adapter = request.adapter;
        let started = self.started(adapter.0).unwrap();
        assert_eq!(started.started.nonce, request.adapter_nonce);
        let binding = Binding {
            session: self.session.clone(),
            adapter,
            nonce: request.adapter_nonce,
            generation: request.generation,
            boot: boot_session().unwrap(),
        };
        let same =
            SameAccount::admit(&self.session, adapter, &self.account, Ok(started.account)).unwrap();
        let job = Job::create(&binding.job()).unwrap();
        self.ledger.watch(job, binding, same).unwrap()
    }

    /// Permits request `number` in the job of `watched`.
    fn permit(&self, number: u32, watched: &Watched) {
        let job = watched.binding().job();
        self.answer(
            number,
            ReadyAnswer::Launch {
                grant: Grant::Job { job },
            },
        );
    }

    fn grant(&self, number: u32) -> Watched {
        let watched = self.make_job(number);
        self.permit(number, &watched);
        watched
    }

    /// Ends the job and proves the end, as the owner does once the host released its lock.
    fn settle(&self, watched: &Watched) -> Settlement {
        let lock = self.lock(watched.adapter().0);
        watched.settle(&|| Ok(!is_locked(&lock)?), Instant::now() + LIMIT)
    }
}

fn sha256(path: &Path) -> String {
    let digest =
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &std::fs::read(path).unwrap());
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[track_caller]
fn proven(settlement: Settlement) -> Proof {
    match settlement {
        Settlement::Proven(proof) => proof,
        Settlement::Unproven { running, unclear } => panic!("unproven: {running:?} {unclear:?}"),
    }
}

fn reclaimed() -> Left {
    Left {
        reclaimed: true,
        ..Left::default()
    }
}

/// The host registers before it asks, and starts nothing before the owner permits it. It starts
/// the adapter in the job that the owner made, with its own standard streams, records it before it
/// runs, and records how it ended and that the end is proved before its lock is free. Then nothing
/// of the session is open in the host any more.
#[test]
fn a_host_starts_its_adapter_in_order_and_records_how_it_ended() {
    let _quiet = quiet();
    for code in [7, 0] {
        let mut fixture = Fixture::new();
        let mut host = fixture.start(&[(HOLD, "Released")]);
        let request = fixture.request(1);
        let started = fixture.started(1).unwrap();
        assert_eq!(
            started.started,
            AdapterStarted {
                protocol: PROTOCOL,
                adapter: AdapterInstanceId(1),
                nonce: request.adapter_nonce.clone(),
                start: EditorStart(1),
            }
        );
        assert_eq!(started.account, fixture.account);
        assert_eq!(request.session, fixture.session);
        assert_eq!(
            (request.adapter, request.generation),
            (AdapterInstanceId(1), ExecutionGeneration(1))
        );
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(fixture.recorded(1), None);
        assert!(is_locked(&fixture.lock(1)).unwrap());

        let watched = fixture.grant(1);
        assert_eq!(host.expect_output("adapter ready"), "1");
        let adapter = Process::find(fixture.recorded(1).unwrap())
            .unwrap()
            .unwrap();
        assert!(watched.job().contains(&adapter).unwrap());
        host.tell("hello");
        assert_eq!(host.expect_output("echo "), "hello");
        assert_eq!(host.expect("adapter says "), "hello");
        host.tell(&format!("exit {code}"));

        host.expect("stage Released");
        assert!(!is_locked(&fixture.lock(1)).unwrap());
        assert_eq!(adapter.exit_code().unwrap(), Some(code));
        // The host still runs, but let go of its standard output once the adapter ran: the editor
        // sees the end of the adapter's output when the adapter ends.
        let output = host.whole_output();
        assert!(
            !output.iter().any(|line| line.contains("echo exit")),
            "{output:?}"
        );
        let result = fixture.result(1).unwrap();
        assert_eq!(
            result,
            HostResult {
                result: AdapterResult {
                    nonce: started.started.nonce.clone(),
                    end: AdapterEnd::Exited { code: code as i32 },
                    left: reclaimed(),
                },
                session: fixture.session.clone(),
                adapter: AdapterInstanceId(1),
                job: Some(job_name(&fixture.session, AdapterInstanceId(1))),
                generation: Some(ExecutionGeneration(1)),
                account: fixture.account.clone(),
                boot: boot_session().unwrap(),
                proof: Some(HostProof {
                    members: 1,
                    // The way that the host ran: ordinary rights here, elevated ones on the
                    // runners of the CI.
                    support: fixture.account.support().unwrap(),
                    in_time: true,
                }),
            }
        );
        assert_eq!(host.stages(), STAGES);
        // The owner proves it as well, by itself, as it ends the generation.
        let lock = fixture.lock(1);
        let ended = end_generation(
            reclaim::Output::Unknown,
            &watched,
            &lock,
            reclaim::Deadline::after(LIMIT),
        );
        let EndOfJob::Proved(proof) = ended.job else {
            panic!("{ended:?}");
        };
        assert_eq!(proof.members(), 1);

        // Once the owner lets go of the session as well, it can be moved.
        let path = fixture.dir().root.path().to_path_buf();
        fixture.close();
        std::fs::rename(&path, path.with_extension("moved")).unwrap();
        fixture.go();
        assert_eq!(host.ended(), Ok(code as u8));
    }
}

/// Step 1: a host that does not fit the session takes no number and leaves no file.
#[test]
fn a_host_whose_session_does_not_fit_takes_no_number() {
    let refused = |fixture: &Fixture, options: &[(&str, &str)], expected: &str| {
        let mut host = fixture.start(options);
        let error = host.ended().unwrap_err();
        assert!(error.contains(expected), "{expected:?}: {error}");
        assert!(fixture.dir().adapters.names().unwrap().is_empty());
        assert!(fixture.dir().generations.names().unwrap().is_empty());
        assert!(host.stages().is_empty());
    };
    let other_logon = |record: &mut serde_json::Value| {
        let logon = record["account"]["logon"].as_u64().unwrap();
        record["account"]["logon"] = json!(logon ^ 1);
    };
    refused(
        &Fixture::changed(other_logon),
        &[],
        "different rights (logon session)",
    );
    refused(
        &Fixture::new(),
        &[(ACCOUNT, "unreadable")],
        "cannot be read",
    );
    let no_account = |record: &mut serde_json::Value| {
        record.as_object_mut().unwrap().remove("account");
    };
    refused(&Fixture::changed(no_account), &[], "records no account");
    let other_boot = |record: &mut serde_json::Value| record["boot"] = json!("another");
    refused(
        &Fixture::changed(other_boot),
        &[],
        "Windows was started again",
    );

    let fixture = Fixture::new();
    fixture.dir().root.remove_file(CLAIM).unwrap();
    let claim = Claim {
        session: fixture.session.clone(),
        instance: "another-window".parse().unwrap(),
    };
    fixture.dir().root.publish(CLAIM, &claim).unwrap();
    refused(&fixture, &[], "did not claim");
    let fixture = Fixture::new();
    fixture.dir().root.remove_file(REQUEST).unwrap();
    refused(&fixture, &[], "no request");
    let fixture = Fixture::new();
    fixture.dir().root.publish(STOP, &json!({})).unwrap();
    refused(&fixture, &[], "ending");

    // A host that works in the session, also when the editor names it otherwise (R-4 of
    // DBG1_WD_REVIEW_R1.md).
    let fixture = Fixture::new();
    fixture.make_junction();
    let session = fixture.dir().root.path().to_path_buf();
    let state = fixture.temp.path().join("state");
    for working in [
        session.clone(),
        PathBuf::from(session.to_str().unwrap().to_uppercase()).join("io"),
        fixture
            .temp
            .path()
            .join(JUNCTION)
            .join(session.strip_prefix(&state).unwrap()),
    ] {
        let mut host = fixture.start_in(&[], &working);
        let error = host.ended().unwrap_err();
        assert!(
            error.contains("would run in the directory of the session"),
            "{working:?}: {error}"
        );
        assert!(fixture.dir().adapters.names().unwrap().is_empty());
        assert!(host.stages().is_empty());
    }
}

/// Answers `request` with a permission in its job, after `change`.
fn ready(fixture: &Fixture, request: &GenerationRequest, change: &dyn Fn(&mut Ready)) {
    let mut ready = Ready {
        session: fixture.session.clone(),
        adapter: request.adapter,
        generation: request.generation,
        nonce: request.nonce.clone(),
        answer: ReadyAnswer::Launch {
            grant: Grant::Job {
                job: job_name(&fixture.session, request.adapter),
            },
        },
    };
    change(&mut ready);
    fixture.publish_ready(1, &ready);
}

/// Step 3: without a permission for exactly this request, in the job of exactly this adapter, the
/// host starts nothing and opens no job, and says why.
#[test]
fn a_host_that_is_not_permitted_starts_nothing() {
    let _quiet = quiet();
    type Answer = fn(&Fixture, &GenerationRequest);
    let cases: [(Answer, &str); 8] = [
        (
            |fixture, _| {
                fixture.answer(
                    1,
                    ReadyAnswer::Refused {
                        message: "no more runs".into(),
                    },
                );
            },
            "no more runs",
        ),
        (
            |fixture, _| {
                fixture.answer(
                    1,
                    ReadyAnswer::Refused {
                        message: String::new(),
                    },
                );
            },
            "refused to start",
        ),
        (
            |fixture, request| {
                ready(fixture, request, &|ready| {
                    ready.nonce = Nonce::random().unwrap()
                });
            },
            "another request",
        ),
        (
            |fixture, request| {
                ready(fixture, request, &|ready| {
                    ready.adapter = AdapterInstanceId(2)
                })
            },
            "another adapter",
        ),
        (
            |fixture, request| {
                ready(fixture, request, &|ready| {
                    ready.generation = ExecutionGeneration(2)
                });
            },
            "another adapter",
        ),
        (
            |fixture, request| {
                let job = job_name(&fixture.session, AdapterInstanceId(2));
                ready(fixture, request, &|ready| {
                    ready.answer = ReadyAnswer::Launch {
                        grant: Grant::Job { job: job.clone() },
                    };
                });
            },
            "job of another adapter",
        ),
        (
            |fixture, request| {
                let file = FileReference {
                    path: "input".into(),
                    device: 1,
                    inode: 2,
                };
                let grant = Grant::Files {
                    stdin: file.clone(),
                    stdout: file.clone(),
                    stderr: file,
                    cwd: "contest".into(),
                };
                ready(fixture, request, &|ready| {
                    ready.answer = ReadyAnswer::Launch {
                        grant: grant.clone(),
                    };
                });
            },
            "does not know",
        ),
        (
            |fixture, request| fixture.publish_ready(1, &json!({"nonce": request.nonce})),
            "invalid",
        ),
    ];
    let not_permitted = |fixture: &Fixture, host: &mut Started, expected: &str| {
        let error = host.ended().unwrap_err();
        assert!(error.contains(expected), "{expected:?}: {error}");
        let result = fixture.result(1).unwrap();
        let AdapterEnd::NotStarted { message } = &result.result.end else {
            panic!("{result:?}");
        };
        assert!(message.contains(expected), "{message}");
        assert_eq!((&result.job, result.generation), (&None, None));
        assert!(!result.result.left.reclaimed);
        assert_eq!(fixture.recorded(1), None);
        assert!(!is_locked(&fixture.lock(1)).unwrap());
        assert_eq!(
            host.stages(),
            ["Numbered", "Registered", "Requested", "Released"]
        );
    };
    for (answer, expected) in cases {
        let fixture = Fixture::new();
        let mut host = fixture.start(&[]);
        // The job of the adapter is there: a host that took a wrong answer would start in it.
        let watched = fixture.make_job(1);
        let request = fixture.request(1);
        answer(&fixture, &request);
        not_permitted(&fixture, &mut host, expected);
        assert_eq!(proven(fixture.settle(&watched)).members(), 0, "{expected}");
    }

    // No answer in time.
    let fixture = Fixture::new();
    let mut host = fixture.start(&[(READY, "300")]);
    not_permitted(&fixture, &mut host, "did not answer in time");
    // The owner is gone while the host waits.
    let mut fixture = Fixture::new();
    let mut host = fixture.start(&[]);
    fixture.request(1);
    fixture.release();
    not_permitted(&fixture, &mut host, "atc has ended");
}

/// Steps 3 and 4: a host that may not use what it was permitted starts nothing. It opens the job
/// only to hold its members at once, and only if nothing joined it before and it is as its owner
/// made it. Once the job is open, the host ends it and proves its end, also when nothing started.
#[test]
fn a_host_that_cannot_use_its_job_starts_nothing() {
    let _quiet = quiet();
    let not_started = |fixture: &Fixture, host: &mut Started, expected: &str| {
        let error = host.ended().unwrap_err();
        assert!(error.contains(expected), "{expected:?}: {error}");
        let result = fixture.result(1).unwrap();
        assert!(
            matches!(&result.result.end, AdapterEnd::NotStarted { message } if message.contains(expected)),
            "{result:?}"
        );
        assert_eq!(result.generation, Some(ExecutionGeneration(1)));
        assert_eq!(fixture.recorded(1), None);
        assert!(!host.stages().contains(&"Created"));
        result
    };

    // The owner answered, but no job has the name.
    let fixture = Fixture::new();
    let mut host = fixture.start(&[]);
    let job = job_name(&fixture.session, AdapterInstanceId(1));
    fixture.answer(
        1,
        ReadyAnswer::Launch {
            grant: Grant::Job { job },
        },
    );
    let result = not_started(&fixture, &mut host, "had ended the job");
    assert_eq!(result.job, None);
    assert!(!result.result.left.reclaimed);
    assert_eq!(result.proof, None);
    assert!(
        result.result.left.unclear[0].contains("nothing had it any more"),
        "{result:?}"
    );

    // Something joined the job first, or it was closed.
    let prepares: [fn(&Job); 2] = [
        |job| drop(Member::start(job, &idle_program())),
        |job| job.close().unwrap(),
    ];
    for prepare in prepares {
        let fixture = Fixture::new();
        let mut host = fixture.start(&[]);
        let watched = fixture.make_job(1);
        prepare(watched.job());
        fixture.permit(1, &watched);
        let result = not_started(&fixture, &mut host, "cannot be used");
        assert_eq!(result.job, None);
        // O-4 of DBG1_WC3B2_REVIEW_R1.md: the host opened the job, and refused it.
        assert!(
            result.result.left.unclear[0].contains("could not open it or refused it"),
            "{result:?}"
        );
        let _ = fixture.settle(&watched);
        assert!(!crate::debugger::platform::windows::job::tests::has_living_member(watched.job()));
    }

    // The input is no file, or the source changed since it was built.
    let fixture = Fixture::new();
    fixture.dir().root.remove_file(SessionDir::INPUT).unwrap();
    fixture.dir().root.create_child(SessionDir::INPUT).unwrap();
    let mut host = fixture.start(&[]);
    let watched = fixture.grant(1);
    let result = not_started(&fixture, &mut host, "not a regular file");
    assert_eq!(result.job, None);
    assert!(
        result.result.left.unclear[0].contains("never opened it"),
        "{result:?}"
    );
    assert_eq!(proven(fixture.settle(&watched)).members(), 0);
    let fixture = Fixture::new();
    let request = fixture
        .dir()
        .root
        .read::<Request>(REQUEST)
        .unwrap()
        .unwrap();
    std::fs::write(&request.source, "int main() { return 1; }\n").unwrap();
    let mut host = fixture.start(&[]);
    let watched = fixture.grant(1);
    assert_eq!(not_started(&fixture, &mut host, "was changed").job, None);
    assert_eq!(proven(fixture.settle(&watched)).members(), 0);

    // The adapter cannot be started, or would run in the session directory, however it is named, or
    // in one that cannot be compared with it: the job was open.
    for (program, expected) in [
        ("missing", "cannot be started"),
        ("session", "in the directory of the session"),
        (
            "session in other letters",
            "in the directory of the session",
        ),
        (
            "session through a junction",
            "in the directory of the session",
        ),
        ("nowhere", "cannot be shown to run outside"),
    ] {
        let fixture = Fixture::new();
        fixture.make_junction();
        let mut host = fixture.start(&[(PROGRAM, program)]);
        let watched = fixture.grant(1);
        let result = not_started(&fixture, &mut host, expected);
        assert_eq!(result.job, Some(watched.binding().job()));
        assert_eq!(result.result.left, reclaimed());
        assert_eq!(proven(fixture.settle(&watched)).members(), 0);
    }
}

/// Wherever a host is ended, the owner proves that nothing of it runs any more, and the records say
/// how far it came: a number without `started`, `started` without a request, a request without a
/// process, a process that never ran. A host that is ended leaves no result.
#[test]
fn a_host_that_is_ended_at_any_stage_leaves_nothing_that_runs() {
    let _quiet = quiet();
    for name in &STAGES[..9] {
        let at = stage(name);
        let fixture = Fixture::new();
        let mut host = fixture.start(&[(HOLD, name)]);
        let watched = (at >= stage("Requested")).then(|| fixture.grant(1));
        if at >= stage("Running") {
            assert_eq!(host.expect_output("adapter ready"), "1");
        }
        if at >= stage("Ending") {
            host.tell("exit 0");
        }
        host.expect(&format!("stage {name}"));
        let adapter = fixture
            .recorded(1)
            .map(|recorded| Process::find(recorded).unwrap().unwrap());
        host.kill();

        assert!(!is_locked(&fixture.lock(1)).unwrap(), "{name}");
        assert_eq!(fixture.result(1), None, "{name}");
        assert_eq!(
            fixture.started(1).is_some(),
            at >= stage("Registered"),
            "{name}"
        );
        let request = fixture
            .dir()
            .generations
            .contains("1.request.json")
            .unwrap();
        assert_eq!(request, at >= stage("Requested"), "{name}");
        assert_eq!(adapter.is_some(), at >= stage("Recorded"), "{name}");
        if let Some(watched) = watched {
            let members = proven(fixture.settle(&watched)).members();
            assert_eq!(members, usize::from(at >= stage("Created")), "{name}");
        }
        if let Some(adapter) = adapter {
            assert!(adapter.has_ended().unwrap(), "{name}");
        }
        // It ran only once it had been recorded and resumed.
        let output = host.whole_output();
        let ran = output.iter().any(|line| line.contains("adapter ready"));
        assert_eq!(ran, at >= stage("Running"), "{name}: {output:?}");
    }
}

/// The owner is gone while the adapter runs: the host ends it, proves that every process of the job
/// has ended, and records that. Once the owner is gone, this record is what a later atc can use.
#[test]
fn the_end_of_the_owner_ends_the_adapter_and_the_host_proves_it() {
    let _quiet = quiet();
    let mut fixture = Fixture::new();
    let mut host = fixture.start(&[]);
    let watched = fixture.grant(1);
    assert_eq!(host.expect_output("adapter ready"), "1");
    let adapter = Process::find(fixture.recorded(1).unwrap())
        .unwrap()
        .unwrap();
    // The owner ends, and with it its handle to the job.
    drop(watched);
    fixture.release();
    assert_eq!(host.ended(), Ok(1));
    assert!(adapter.has_ended().unwrap());
    let result = fixture.result(1).unwrap();
    assert_eq!(
        result.result.end,
        AdapterEnd::Stopped {
            cause: StopCause::OwnerGone
        }
    );
    assert_eq!(result.result.left, reclaimed());
    assert_eq!(
        result.job,
        Some(job_name(&fixture.session, AdapterInstanceId(1)))
    );
    assert_eq!(result.generation, Some(ExecutionGeneration(1)));

    // A later atc takes this record as the proof, and removes the session, if the host ran with
    // the ordinary rights of a user. The runners of the CI run elevated, which has not been
    // verified: there the record proves nothing, and the session stays.
    fixture.close();
    let earlier = reclaim::examine(&fixture.store, &fixture.session);
    match fixture.account.support().unwrap() {
        Support::Standard => {
            let Earlier::Stopped(stop) = earlier else {
                panic!("{earlier:?}");
            };
            assert_eq!(stop.why(), Why::ByHosts);
            reclaim::remove_earlier(&fixture.store, stop).unwrap();
            assert!(fixture.store.sessions.names().unwrap().is_empty());
        }
        Support::Elevated => match earlier {
            Earlier::Unconfirmed { detail, recovery } => {
                assert_eq!(recovery, Recovery::Restart);
                assert!(detail.contains("ran elevated"), "{detail}");
            }
            other => panic!("{other:?}"),
        },
    }
}

/// The owner is gone after the adapter was recorded, but before it ran: it never runs.
#[test]
fn an_adapter_whose_owner_is_gone_before_it_ran_never_runs() {
    let _quiet = quiet();
    let mut fixture = Fixture::new();
    let mut host = fixture.start(&[(HOLD, "Recorded")]);
    let watched = fixture.grant(1);
    host.expect("stage Recorded");
    let adapter = Process::find(fixture.recorded(1).unwrap())
        .unwrap()
        .unwrap();
    drop(watched);
    fixture.release();
    fixture.go();
    let error = host.ended().unwrap_err();
    assert!(error.contains("owner of the session is gone"), "{error}");
    assert!(adapter.has_ended().unwrap());
    let result = fixture.result(1).unwrap();
    assert!(matches!(result.result.end, AdapterEnd::NotStarted { .. }));
    assert_eq!(result.result.left, reclaimed());
    assert!(!host.stages().contains(&"Running"));
    let output = host.whole_output();
    assert!(
        !output.iter().any(|line| line.contains("adapter ready")),
        "{output:?}"
    );
}

/// The owner and the host are gone at once. Then nobody proved the end, nothing says that it was
/// proved, and nothing can prove it any more: the job ends with its last handle, which is no proof
/// (DBG1_WC3_DESIGN.md 6.2). Also a host that had proved it, but was ended before it recorded that,
/// leaves no proof.
#[test]
fn when_the_owner_and_the_host_are_gone_at_once_nothing_is_proved() {
    let _quiet = quiet();
    for hold in [None, Some("Settled")] {
        let mut fixture = Fixture::new();
        let options = hold
            .map(|hold| (HOLD, hold))
            .into_iter()
            .collect::<Vec<_>>();
        let mut host = fixture.start(&options);
        let watched = fixture.grant(1);
        assert_eq!(host.expect_output("adapter ready"), "1");
        let adapter = Process::find(fixture.recorded(1).unwrap())
            .unwrap()
            .unwrap();
        let name = watched.binding().job();
        if hold.is_some() {
            // The owner is gone first; the host ends the job, proves it, and is ended then.
            drop(watched);
            fixture.release();
            host.expect("stage Settled");
            host.kill();
        } else {
            host.kill();
            drop(watched);
            fixture.release();
        }
        assert!(adapter.wait(LIMIT).unwrap());
        assert_eq!(fixture.result(1), None);
        assert!(fixture.started(1).is_some());
        assert!(Job::open(&name).unwrap().is_none());
        // A later atc does not take that for an end.
        match reclaim::examine(&fixture.store, &fixture.session) {
            Earlier::Unconfirmed { detail, recovery } => {
                assert_eq!(recovery, Recovery::Restart);
                assert!(detail.contains("left no result"), "{detail}");
            }
            other => panic!("{other:?}"),
        }
    }
}

/// A member that the host cannot hold keeps it from proving the end. It records that, and how the
/// adapter ended.
#[test]
fn a_host_that_cannot_prove_the_end_records_why() {
    let _hiding = hiding();
    // The host is another process. It gets a copy of this process's token as it is when it starts,
    // and on the runners of the CI that token may look at every process (CI run 49229799288). So it
    // has to give that up before the host starts, not only before the member is hidden.
    give_up_debugging_others();
    let fixture = Fixture::new();
    let mut host = fixture.start(&[(HOLD, "Running")]);
    let watched = fixture.grant(1);
    assert_eq!(host.expect_output("adapter ready"), "1");
    host.expect("stage Running");
    // A member that may not be looked at, as one that took its rights away at once.
    let (suspended, member) = Member::suspended(watched.job(), &idle_program());
    restrict(&member.with_every_right(), None);
    fixture.go();
    host.tell("exit 0");
    assert_eq!(host.ended(), Ok(0));
    let result = fixture.result(1).unwrap();
    assert_eq!(result.result.end, AdapterEnd::Exited { code: 0 });
    let left = result.result.left;
    assert!(!left.reclaimed);
    let pid = member.process.id().pid.to_string();
    assert!(
        left.unclear.iter().any(|reason| reason.contains(&pid)),
        "{left:?}"
    );
    let _ = fixture.settle(&watched);
    assert!(member.process.wait(LIMIT).unwrap());
    drop(suspended);
}

/// A result that cannot be published is not published in part, and the host still lets go of
/// everything.
#[test]
fn a_result_that_cannot_be_published_claims_nothing() {
    let _quiet = quiet();
    let fixture = Fixture::new();
    let before = json!({"placeholder": true});
    fixture
        .dir()
        .adapters
        .publish(&numbered(1, "result"), &before)
        .unwrap();
    let mut host = fixture.start(&[]);
    let watched = fixture.grant(1);
    assert_eq!(host.expect_output("adapter ready"), "1");
    let adapter = Process::find(fixture.recorded(1).unwrap())
        .unwrap()
        .unwrap();
    host.tell("exit 0");
    assert!(host.ended().is_err());
    let after = fixture
        .dir()
        .adapters
        .read::<serde_json::Value>(&numbered(1, "result"))
        .unwrap();
    assert_eq!(after, Some(before));
    assert!(!is_locked(&fixture.lock(1)).unwrap());
    assert!(adapter.has_ended().unwrap());
    assert_eq!(proven(fixture.settle(&watched)).members(), 1);
}

/// S-4 of DBG1_WC3B1_REVIEW_R1.md: a result says that every process has ended only by a proof of
/// the host itself about the job of its own session, number, generation, nonce, and start of
/// Windows. Any other proof is not taken, and neither is anything unproved.
#[test]
fn only_a_proof_of_its_own_job_is_recorded() {
    let _quiet = quiet();
    let session = SessionId::random().unwrap();
    let account = Account::current().unwrap();
    let own = Binding {
        session: session.clone(),
        adapter: AdapterInstanceId(1),
        nonce: Nonce::random().unwrap(),
        generation: ExecutionGeneration(1),
        boot: boot_session().unwrap(),
    };
    let same = |binding: &Binding| {
        SameAccount::admit(
            &binding.session,
            binding.adapter,
            &account,
            Ok(account.clone()),
        )
        .unwrap()
    };
    let by_host_by = |binding: &Binding, is_late: bool| {
        let made = Job::create(&binding.job()).unwrap();
        let mut tally = Tally::open(binding.clone(), same(binding))
            .unwrap()
            .unwrap();
        let settlement = if is_late {
            tally.settle_late(Instant::now() + Duration::from_millis(200))
        } else {
            tally.settle(Instant::now() + LIMIT)
        };
        drop(made);
        settlement
    };
    let by_host = |binding: &Binding| by_host_by(binding, false);
    let made = |in_time| {
        Some(HostProof {
            members: 0,
            // Ordinary rights here, elevated ones on the runners of the CI.
            support: account.support().unwrap(),
            in_time,
        })
    };
    assert_eq!(left(by_host(&own), &own), (reclaimed(), made(true)));
    // O-3 of DBG1_WC3B2_REVIEW_R1.md: a proof that came after its deadline still says that the
    // processes are gone, and the record says that it came late.
    assert_eq!(
        left(by_host_by(&own, true), &own),
        (reclaimed(), made(false))
    );

    let others = [
        Binding {
            adapter: AdapterInstanceId(2),
            ..own.clone()
        },
        Binding {
            generation: ExecutionGeneration(2),
            ..own.clone()
        },
        Binding {
            nonce: Nonce::random().unwrap(),
            ..own.clone()
        },
        Binding {
            boot: "another".into(),
            ..own.clone()
        },
        Binding {
            session: SessionId::random().unwrap(),
            ..own.clone()
        },
    ];
    for other in &others {
        let (left, made) = left(by_host(other), &own);
        assert!(!left.reclaimed, "{other:?}");
        assert!(left.unclear[0].contains("not this host's own"), "{left:?}");
        assert_eq!(made, None);
    }
    // A proof of the owner about the same job is the owner's.
    let ledger = Ledger::start().unwrap();
    let watched = ledger
        .watch(Job::create(&own.job()).unwrap(), own.clone(), same(&own))
        .unwrap();
    let settlement = watched.settle(&|| Ok(true), Instant::now() + LIMIT);
    assert_eq!(left(settlement, &own).1, None);

    let running = vec![ProcessId {
        pid: 4,
        start_seconds: 1,
        start_microseconds: 2,
    }];
    let unproven = Settlement::Unproven {
        running: running.clone(),
        unclear: Vec::new(),
    };
    assert_eq!(
        left(unproven, &own),
        (
            Left {
                reclaimed: false,
                running,
                ..Left::default()
            },
            None
        )
    );
    let unproven = Settlement::Unproven {
        running: Vec::new(),
        unclear: Vec::new(),
    };
    let (left, made) = left(unproven, &own);
    assert!(!left.reclaimed && !left.unclear.is_empty(), "{left:?}");
    assert_eq!(made, None);
}

/// O-2 of DBG1-WC-1 and L-4 of DBG1-WB R1: once the owner gave a number up, under its lock, no
/// host registers with it, also one that made its lock file before and was only late. A number that
/// a host holds is not given up, and one that a host registered with never is.
#[test]
fn a_number_that_the_owner_gave_up_is_never_registered() {
    let fixture = Fixture::new();
    let directory = fixture.dir();
    let checked = Checked {
        request: directory.root.read(REQUEST).unwrap().unwrap(),
        account: fixture.account.clone(),
        own: fixture.account.clone(),
        boot: boot_session().unwrap(),
    };
    let registers = |number| {
        register(
            directory,
            &fixture.session,
            AdapterInstanceId(number),
            EditorStart(1),
            &checked,
        )
    };
    let gives_up = |number| skip(directory, AdapterInstanceId(number)).unwrap();

    // A host made the lock file of number 1, but has not locked it yet when the owner gives it up.
    let (number, late) = take_number(directory).unwrap();
    assert_eq!(number, AdapterInstanceId(1));
    drop(late);
    assert_eq!(gives_up(1), Skip::Skipped);
    assert_eq!(gives_up(1), Skip::Skipped);
    let _late = FileLock::take(&fixture.lock(1)).unwrap();
    let error = registers(1).unwrap_err();
    assert!(
        error.to_string().contains("gave up adapter number 1"),
        "{error}"
    );
    assert!(fixture.started(1).is_none());

    // While a host holds the lock, the number is not given up. Once it registered, it never is.
    let (number, held) = take_number(directory).unwrap();
    assert_eq!(number, AdapterInstanceId(2));
    assert_eq!(gives_up(2), Skip::Held);
    let (nonce, same) = registers(2).unwrap();
    assert_eq!(same.adapter(), AdapterInstanceId(2));
    drop(held);
    assert_eq!(gives_up(2), Skip::Registered);
    assert_eq!(fixture.started(2).unwrap().started.nonce, nonce);
    assert!(!directory.adapters.contains("2.skipped.json").unwrap());

    // A host goes on with the next number, never with one that was given up.
    let (number, _held) = take_number(directory).unwrap();
    assert_eq!(number, AdapterInstanceId(3));

    // A host that finds the owner gone after it took a number registers nothing.
    let mut fixture = Fixture::new();
    fixture.release();
    let mut host = fixture.start(&[]);
    let error = host.ended().unwrap_err();
    assert!(error.contains("owner of the session is gone"), "{error}");
    assert_eq!(host.stages(), ["Numbered"]);
    assert!(fixture.started(1).is_none());
    assert!(!is_locked(&fixture.lock(1)).unwrap());
}

/// What the host starts may be written to a log, but the values of its variables must not.
#[test]
fn what_a_host_starts_shows_no_values_of_variables() {
    let program = Program {
        path: r"C:\gdb.exe".into(),
        arguments: vec!["-i=dap".into()],
        directory: r"C:\contest".into(),
        environment: vec![("ATC_TEST_NAME".into(), "secret value".into())],
        held: Vec::new(),
        kept_until_created: Vec::new(),
    };
    let shown = format!("{program:?}");
    assert!(
        shown.contains("ATC_TEST_NAME") && shown.contains("-i=dap"),
        "{shown}"
    );
    assert!(!shown.contains("secret value"), "{shown}");
}

// O-1 of DBG1_WC3B2_REVIEW_R1.md (appendix A): standard streams that share a handle.
const ALIAS: &str = "ATC_TEST_HOST_ALIAS";
const ALIAS_REPORT: &str = "ATC_TEST_HOST_ALIAS_REPORT";

/// Gives this process standard streams that share handles as `ALIAS` says, with strict handle
/// checks (closing a closed handle raises an exception), lets go of them as a host does, and writes
/// what it found to `ALIAS_REPORT`.
#[test]
#[ignore = "launched as a child process by host tests"]
fn aliased_streams_helper() {
    use std::os::windows::io::IntoRawHandle as _;
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, GetFileType};
    use windows_sys::Win32::System::SystemServices::{
        PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY,
        PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY_0,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessHandleCount, ProcessStrictHandleCheckPolicy,
        SetProcessMitigationPolicy,
    };

    let case = std::env::var(ALIAS).unwrap();
    let report = PathBuf::from(std::env::var(ALIAS_REPORT).unwrap());
    let directory = report.parent().unwrap().to_path_buf();
    let open = |name: &str| -> HANDLE {
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(format!("{case}.{name}")))
            .unwrap()
            .into_raw_handle()
    };
    let (a, b, c) = (open("a"), open("b"), open("c"));
    let [input, output, error] = match case.as_str() {
        "none" => [a, b, c],
        "io" => [a, a, c],
        "ie" => [a, b, a],
        "oe" => [b, a, a],
        "ioe" => [a, a, a],
        other => panic!("{other}"),
    };
    let count = || {
        let mut count = 0;
        // SAFETY: plain system call with a valid output.
        assert_ne!(
            unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
            0
        );
        count
    };
    let strict = PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY {
        Anonymous: PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY_0 { Flags: 0b11 },
    };
    // SAFETY: plain system calls with open handles and a valid input.
    unsafe {
        assert_ne!(SetStdHandle(STD_INPUT_HANDLE, input), 0);
        assert_ne!(SetStdHandle(STD_OUTPUT_HANDLE, output), 0);
        assert_ne!(SetStdHandle(STD_ERROR_HANDLE, error), 0);
        assert_ne!(
            SetProcessMitigationPolicy(
                ProcessStrictHandleCheckPolicy,
                (&raw const strict).cast(),
                size_of_val(&strict),
            ),
            0,
            "{}",
            io::Error::last_os_error()
        );
    }
    let before = count();
    let released = release_standard_streams();
    let after = count();

    let mut problems = Vec::new();
    if let Err(error) = released {
        problems.push(format!("not released: {error}"));
    }
    // SAFETY: plain system calls.
    let (new_input, new_output, new_error) = unsafe {
        (
            GetStdHandle(STD_INPUT_HANDLE),
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        )
    };
    // A closed old handle's number can come back for a new one, so the kind of file tells them
    // apart: the old ones are files on disk, the new ones `NUL`.
    for (name, handle) in [("input", new_input), ("output", new_output)] {
        // SAFETY: an open handle.
        if unsafe { GetFileType(handle) } != FILE_TYPE_CHAR {
            problems.push(format!("the {name} is not NUL"));
        }
    }
    if new_input == new_output {
        problems.push("the input and the output got one handle".into());
    }
    if new_error != error {
        problems.push("the standard error changed".into());
    }
    // Exactly the old handles that no stream uses any more are closed, each once.
    let mut gone: Vec<HANDLE> = [input, output]
        .into_iter()
        .filter(|handle| *handle != error)
        .collect();
    gone.dedup();
    let expected = before + 2 - gone.len() as u32;
    if after != expected {
        problems.push(format!(
            "{before} handles before, {after} after, {expected} expected"
        ));
    }
    for handle in [a, b, c]
        .into_iter()
        .filter(|handle| !gone.contains(handle))
    {
        let mut flags = 0;
        // SAFETY: a handle that must still be open; strict checks raise if it is not.
        if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
            problems.push("a handle that a stream uses was closed".into());
        }
    }
    let text = if problems.is_empty() {
        "ok".to_owned()
    } else {
        problems.join("\n")
    };
    std::fs::write(&report, text).unwrap();
}

/// Standard streams that share a handle: the host closes each old handle once, and none that a
/// stream still uses. Each case runs in its own process with strict handle checks.
#[test]
fn standard_streams_that_share_a_handle_are_let_go_of_once() {
    let temp = tempfile::tempdir().unwrap();
    for case in ["none", "io", "ie", "oe", "ioe"] {
        let report = temp.path().join(format!("{case}.report"));
        let mut child = Helper::command(module_path!(), "aliased_streams_helper")
            .arg("--test-threads=1")
            .env(ALIAS, case)
            .env(ALIAS_REPORT, &report)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut status = None;
        let ended = wait_until(LIMIT, || {
            status = child.try_wait().unwrap();
            status.is_some()
        });
        if !ended {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(ended, "{case}: the helper did not end");
        let status = status.unwrap();
        let found = std::fs::read_to_string(&report).unwrap_or_else(|error| error.to_string());
        assert!(status.success(), "{case}: {status:?} {found}");
        assert_eq!(found, "ok", "{case}");
    }
}
