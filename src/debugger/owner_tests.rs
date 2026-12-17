//! The owner against a scripted editor, host, and launch hook: the real files, locks, and
//! FIFOs, but no editor and no debugger.

use super::*;
use crate::debugger::bridge::{AdapterEnd, ProcessId, Ready, adapter_lock, numbered};
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Program};

const WAIT: Duration = Duration::from_secs(20);

struct Fixture {
    base: PathBuf,
    id: SessionId,
    files: SessionDir,
    handle: SessionHandle,
    notices: u32,
    /// The last field, because fields are dropped in this order: dropping `handle` waits for the
    /// owner, which makes the directory again if it finds its records gone.
    _temp: tempfile::TempDir,
}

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

impl Fixture {
    fn new(limits: Limits) -> Self {
        Self::with(limits, Restarts::WithinAdapter)
    }

    fn with(limits: Limits, restarts: Restarts) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("state");
        let store = self::store(&base);
        let (id, directory, locks) = create(&store).unwrap();
        directory
            .root
            .create_file(SessionDir::INPUT, b"1 2\n")
            .unwrap();
        let contest = temp.path().join("contest");
        std::fs::create_dir(&contest).unwrap();
        std::fs::write(contest.join("A.cpp"), "int main() {}\n").unwrap();
        let request = Request {
            protocol: PROTOCOL,
            session: id.clone(),
            name: "A.cpp".into(),
            language: "cpp".into(),
            adapter: "lldb-dap".into(),
            contest_directory: contest.clone(),
            source: contest.join("A.cpp"),
            // Of "int main() {}\n".
            source_sha256: "bc8bb8e433bf65214540115414c821c904b2a30d60a3ac0424bf9b77a00024b7"
                .into(),
        };
        directory.root.publish(REQUEST, &request).unwrap();
        store
            .requests
            .publish(&format!("{id}.json"), &request)
            .unwrap();
        let files = SessionDir::open(&store.sessions, &id).unwrap();
        let launch = Launch {
            adapter: adapter::AdapterKind::LldbDap,
            restarts,
            input: reference(&directory.root.file(SessionDir::INPUT)).unwrap(),
            cwd: "/contest".into(),
        };
        let handle = Owner::spawn(store, id.clone(), directory, locks, launch, limits).unwrap();
        Self {
            _temp: temp,
            base,
            id,
            files,
            handle,
            notices: 0,
        }
    }

    fn claim(&self) {
        let instance = "window-1".to_owned().try_into().unwrap();
        self.files
            .root
            .publish(
                CLAIM,
                &Claim {
                    session: self.id.clone(),
                    instance,
                },
            )
            .unwrap();
    }

    /// A notice about the first adapter.
    fn notice(&mut self, event: EditorEvent) {
        self.notice_about(1, event);
    }

    fn notice_about(&mut self, start: u32, event: EditorEvent) {
        self.notices += 1;
        let notice = EditorNotice {
            start: EditorStart(start),
            event,
        };
        self.files
            .status
            .publish(&format!("{}.json", self.notices), &notice)
            .unwrap();
    }

    /// A notice about the first adapter that may come after the end of the session: when the end
    /// of a host ended it, the owner can have removed its files before the editor writes. Returns
    /// whether the notice was written. It may fail only because the session was removed.
    fn late_notice(&mut self, event: EditorEvent) -> bool {
        self.notices += 1;
        let notice = EditorNotice {
            start: EditorStart(1),
            event,
        };
        match self
            .files
            .status
            .publish(&format!("{}.json", self.notices), &notice)
        {
            Ok(()) => true,
            // A session leaves `sessions/` in one step before anything of it is erased.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                assert!(
                    !store(&self.base)
                        .sessions
                        .contains(self.id.as_str())
                        .unwrap(),
                    "a notice could not be written, but the session is still there: {error}"
                );
                false
            }
            Err(error) => panic!("a notice could not be written: {error}"),
        }
    }

    fn host(&self, number: u32) -> Host {
        let host = self.unseen_host(number);
        self.register(&host);
        host
    }

    /// A host that holds its lock and has not written its record yet.
    fn unseen_host(&self, number: u32) -> Host {
        let adapter = AdapterInstanceId(number);
        Host {
            adapter,
            nonce: Nonce::random().unwrap(),
            _lock: FileLock::create(&self.files.adapters.file(&adapter_lock(adapter))).unwrap(),
        }
    }

    fn register(&self, host: &Host) {
        let started = AdapterStarted {
            protocol: PROTOCOL,
            adapter: host.adapter,
            nonce: host.nonce.clone(),
            start: EditorStart(host.adapter.0),
        };
        self.files
            .adapters
            .publish(&numbered(host.adapter.0, "started"), &started)
            .unwrap();
    }

    fn request(&self, host: &Host, number: u32) -> Nonce {
        let nonce = Nonce::random().unwrap();
        let request = GenerationRequest {
            session: self.id.clone(),
            adapter: host.adapter,
            adapter_nonce: host.nonce.clone(),
            generation: ExecutionGeneration(number),
            nonce: nonce.clone(),
        };
        self.files
            .generations
            .publish(&numbered(number, "request"), &request)
            .unwrap();
        nonce
    }

    fn read<T: serde::de::DeserializeOwned>(&self, number: u32, kind: &str) -> T {
        let name = numbered(number, kind);
        until(&name, || self.files.generations.read(&name).unwrap())
    }

    /// The host is done: the adapter ended in order.
    fn report(&self, host: Host, left: Left) {
        self.report_end(host, AdapterEnd::Exited { code: 0 }, left);
    }

    fn report_end(&self, host: Host, end: AdapterEnd, left: Left) {
        let result = AdapterResult {
            nonce: host.nonce.clone(),
            end,
            left,
        };
        self.files
            .adapters
            .publish(&numbered(host.adapter.0, "result"), &result)
            .unwrap();
    }

    fn fail(&self, number: u32, nonce: Nonce, message: &str) {
        let failed = Failed {
            nonce,
            message: message.into(),
            launched: true,
            process: Some(GONE),
            pid: Some(GONE.pid),
        };
        self.files
            .generations
            .publish(&numbered(number, "failed"), &failed)
            .unwrap();
    }

    fn guard(&self, number: u32, nonce: Nonce) {
        let record = GuardRecord {
            nonce,
            debug_server: GONE,
        };
        self.files
            .generations
            .publish(&numbered(number, "guard"), &record)
            .unwrap();
    }

    fn refusal(&self, number: u32, nonce: &Nonce) -> String {
        let ready = self.read::<Ready>(number, "ready");
        assert_eq!((ready.generation.0, &ready.nonce), (number, nonce));
        match ready.answer {
            ReadyAnswer::Refused { message } => message,
            ReadyAnswer::Launch { .. } => panic!("request {number} got a run"),
        }
    }

    /// The owner looks several times and does not answer this request.
    fn assert_unanswered(&self, number: u32) {
        std::thread::sleep(10 * POLL);
        let name = numbered(number, "ready");
        assert!(!self.files.generations.contains(&name).unwrap());
    }

    /// Plays one start of the program up to the permission to run.
    fn run(&self, host: &Host, number: u32, process: ProcessId) -> (File, File) {
        let nonce = self.request(host, number);
        self.run_requested(host, number, nonce, process)
    }

    /// The same after the request.
    fn run_requested(
        &self,
        host: &Host,
        number: u32,
        nonce: Nonce,
        process: ProcessId,
    ) -> (File, File) {
        let ready = self.read::<Ready>(number, "ready");
        assert_eq!(
            (&ready.session, ready.adapter, ready.generation.0),
            (&self.id, host.adapter, number)
        );
        assert_eq!(ready.nonce, nonce);
        let ReadyAnswer::Launch {
            grant: Grant::Files { stdout, stderr, .. },
        } = ready.answer
        else {
            panic!("the generation was refused");
        };
        let streams = (writer(&stdout.path), writer(&stderr.path));
        let launched = Launched {
            nonce: nonce.clone(),
            process,
        };
        self.files
            .generations
            .publish(&numbered(number, "launched"), &launched)
            .unwrap();
        self.guard(number, nonce.clone());
        let go = self.read::<Go>(number, "go");
        assert!(go.proceed && go.nonce == nonce);
        assert!(
            !stdout.path.exists() && !stderr.path.exists(),
            "nobody can connect to the streams any more"
        );
        streams
    }

    fn event(&self) -> Event {
        until("an event", || {
            self.handle.next_event(Duration::from_millis(10))
        })
    }

    fn completion(&self) -> Completion {
        until("the end", || {
            match self.handle.next_event(Duration::from_millis(10)) {
                Some(Event::Completed(completion)) => Some(completion),
                _ => None,
            }
        })
    }

    fn output(&self, number: u32, stream: Stream) -> Option<Vec<u8>> {
        self.handle
            .output(ExecutionGeneration(number), stream, 0, 1 << 20)
            .map(|chunk| chunk.bytes)
    }

    fn owner_lock_is_free(&self) -> bool {
        !is_locked(&self.files.owner_lock()).unwrap()
    }

    fn files_are_locked(&self) -> bool {
        is_locked(&self.files.root.file(SessionDir::FILES_LOCK)).unwrap()
    }

    fn assert_everything_is_removed(&self) {
        let store = store(&self.base);
        assert!(store.sessions.names().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
        assert!(store.requests.names().unwrap().is_empty());
        assert!(store.live.names().unwrap().is_empty());
    }

    /// The owner still needs the files: they stay locked, and no sweep removes anything of them
    /// (R3-3 of DBG1_REVIEW_R3.md). Once the owner lock is free, that lock alone tells others.
    fn assert_files_are_kept(&self, when: &str) {
        assert!(self.files_are_locked(), "{when}: files.lock is free");
        let store = store(&self.base);
        let expected = match self.owner_lock_is_free() {
            false => Earlier::Owned,
            true => Earlier::Working("its atc process has not finished".into()),
        };
        assert_eq!(classified(&store, &self.id), expected, "{when}");
        assert!(sweep(&store).unwrap().obstacle.is_some(), "{when}");
        assert_eq!(store.sessions.names().unwrap(), [self.id.to_string()]);
        assert!(
            self.files.root.contains(SessionDir::INPUT).unwrap(),
            "{when}"
        );
        assert!(self.files.root.contains(SESSION).unwrap(), "{when}");
    }
}

struct Host {
    adapter: AdapterInstanceId,
    nonce: Nonce,
    _lock: FileLock,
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

fn writer(path: &Path) -> File {
    OpenOptions::new().write(true).open(path).unwrap()
}

/// No process has this identity: process 1 was not started at time zero.
const GONE: ProcessId = ProcessId {
    pid: i32::MAX,
    start_seconds: 0,
    start_microseconds: 0,
};

fn nothing() -> Left {
    Left {
        reclaimed: true,
        ..Left::default()
    }
}

fn running_program() -> (Child, ProcessId) {
    let child = Program::new("/bin/sleep")
        .arg("60")
        .process_group(0)
        .spawn()
        .unwrap();
    let process = platform::identify(child.id() as i32).unwrap().unwrap();
    (child, process)
}

#[test]
fn restart_gets_the_same_input_but_new_streams_and_the_session_is_removed_at_the_end() {
    let mut fixture = Fixture::new(limits());
    assert_eq!(fixture.event(), Event::Published);
    fixture.claim();
    assert_eq!(fixture.event(), Event::Claimed);
    assert!(store(&fixture.base).requests.names().unwrap().is_empty());
    let host = fixture.host(1);

    let (mut out, mut err) = fixture.run(&host, 1, GONE);
    let first = ExecutionGeneration::FIRST;
    assert_eq!(
        fixture.event(),
        Event::Started {
            generation: first,
            pid: GONE.pid
        }
    );
    out.write_all(b"old out").unwrap();
    err.write_all(b"old err").unwrap();
    until("output of a program that still runs", || {
        (fixture.output(1, Stream::Stdout)? == b"old out").then_some(())
    });

    fixture.notice(EditorEvent::RestartRequested { restarts: 1 });
    let first_input = fixture.read::<Ready>(1, "ready");
    let (mut new_out, _new_err) = fixture.run(&host, 2, GONE);
    assert_eq!(fixture.event(), Event::Expired { generation: first });
    // The old program is still writing. Nothing of it reaches the new run.
    let _ = out.write_all(b"late");
    new_out.write_all(b"new out").unwrap();
    until("output of the new run", || {
        (fixture.output(2, Stream::Stdout)? == b"new out").then_some(())
    });
    assert_eq!(fixture.output(1, Stream::Stdout).unwrap(), b"old out");
    assert_eq!(fixture.output(1, Stream::Stderr).unwrap(), b"old err");
    assert_eq!(fixture.output(2, Stream::Stderr).unwrap(), b"");
    let input = |ready: Ready| match ready.answer {
        ReadyAnswer::Launch {
            grant: Grant::Files { stdin, cwd, .. },
        } => (stdin, cwd),
        ReadyAnswer::Launch { grant } => panic!("{grant:?}"),
        ReadyAnswer::Refused { message } => panic!("{message}"),
    };
    assert_eq!(input(first_input), input(fixture.read::<Ready>(2, "ready")));

    // An exit code of the expired run is not shown as one of the current run.
    fixture.notice(EditorEvent::Exited {
        restarts: 0,
        exit_code: 9,
    });
    fixture.notice(EditorEvent::Exited {
        restarts: 1,
        exit_code: 3,
    });
    assert!(matches!(fixture.event(), Event::Started { .. }));
    assert_eq!(
        fixture.event(),
        Event::Exited {
            generation: ExecutionGeneration(2),
            exit_code: 3
        }
    );
    fixture.notice(EditorEvent::Disconnecting);
    fixture.report(host, nothing());
    assert_eq!(
        fixture.completion(),
        Completion {
            reason: EndReason::Finished,
            reclaim: Reclaim::Reclaimed
        }
    );
    fixture.assert_everything_is_removed();
}

#[test]
fn a_request_that_nobody_takes_leaves_nothing() {
    let fixture = Fixture::new(Limits {
        claim: Duration::from_millis(50),
        ..limits()
    });
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::NotClaimed);
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    fixture.assert_everything_is_removed();
}

#[test]
fn the_reason_of_a_window_that_refuses_is_passed_on() {
    let fixture = Fixture::new(limits());
    let reply = Reply {
        message: "the workspace is not trusted".into(),
    };
    fixture
        .files
        .replies
        .publish("window-1.json", &reply)
        .unwrap();
    assert_eq!(
        fixture.completion().reason,
        EndReason::Rejected("the workspace is not trusted".into())
    );
}

#[test]
fn answers_left_by_an_earlier_request_are_never_used() {
    let fixture = Fixture::new(Limits {
        launch: Duration::from_millis(300),
        ..limits()
    });
    fixture.claim();
    let host = fixture.host(1);
    // As if an earlier start had succeeded under the same number.
    let old = Nonce::random().unwrap();
    fixture
        .files
        .generations
        .publish(
            &numbered(1, "launched"),
            &Launched {
                nonce: old,
                process: GONE,
            },
        )
        .unwrap();
    fixture.request(&host, 1);
    let ready = fixture.read::<Ready>(1, "ready");
    let ReadyAnswer::Launch {
        grant: Grant::Files { stdout, stderr, .. },
    } = ready.answer
    else {
        panic!("the generation was refused");
    };
    let _streams = (writer(&stdout.path), writer(&stderr.path));
    until("the failure", || {
        matches!(fixture.handle.next_event(POLL), Some(Event::Stopping)).then_some(())
    });
    let go = fixture
        .files
        .generations
        .read::<Go>(&numbered(1, "go"))
        .unwrap();
    assert!(go.is_none(), "the program was never allowed to run");
    fixture.report(host, nothing());
    assert!(matches!(
        fixture.completion().reason,
        EndReason::LaunchFailed(_)
    ));
}

#[test]
fn a_program_with_only_one_connected_stream_may_not_run() {
    let fixture = Fixture::new(Limits {
        connect: Duration::from_millis(200),
        ..limits()
    });
    fixture.claim();
    let host = fixture.host(1);
    let nonce = fixture.request(&host, 1);
    let ReadyAnswer::Launch {
        grant: Grant::Files { stdout, .. },
    } = fixture.read::<Ready>(1, "ready").answer
    else {
        panic!("the generation was refused");
    };
    let _stdout = writer(&stdout.path);
    let launched = Launched {
        nonce,
        process: GONE,
    };
    fixture
        .files
        .generations
        .publish(&numbered(1, "launched"), &launched)
        .unwrap();
    let go = fixture.read::<Go>(1, "go");
    assert!(!go.proceed);
    assert!(go.message.contains("output"));
    fixture.report(host, nothing());
    assert!(matches!(
        fixture.completion().reason,
        EndReason::LaunchFailed(message) if message.contains("output")
    ));
}

/// The runs of an adapter that restarts itself are counted, so the session does not go on after
/// a request that gets none. It ends and is reclaimed like any other.
#[test]
fn a_request_that_cannot_be_right_ends_the_session() {
    type Change = fn(&mut serde_json::Value);
    let changes: [(Change, &str); 5] = [
        (
            |request| request["adapterNonce"] = json!(Nonce::random().unwrap()),
            "key of its debug adapter",
        ),
        (
            |request| request["adapter"] = json!(2),
            "not come from the current debug adapter",
        ),
        (
            |request| request["generation"] = json!(9),
            "another run than its file",
        ),
        (
            |request| request["session"] = json!(SessionId::random().unwrap()),
            "another debug session",
        ),
        (|request| *request = json!({}), "cannot be read"),
    ];
    for (change, expected) in changes {
        let fixture = Fixture::new(limits());
        fixture.claim();
        let host = fixture.host(1);
        let _streams = fixture.run(&host, 1, GONE);
        let nonce = Nonce::random().unwrap();
        let mut request = json!({
            "session": fixture.id,
            "adapter": 1,
            "adapterNonce": host.nonce,
            "generation": 2,
            "nonce": nonce,
        });
        change(&mut request);
        let is_request = request.get("nonce").is_some();
        fixture
            .files
            .generations
            .publish(&numbered(2, "request"), &request)
            .unwrap();
        if is_request {
            let message = fixture.refusal(2, &nonce);
            assert!(message.contains(expected), "{message}");
        }
        until("the request to stop", || {
            fixture.files.root.contains(STOP).unwrap().then_some(())
        });
        // Nothing is removed before the adapter has ended and said what is left.
        until("the released lock", || {
            fixture.owner_lock_is_free().then_some(())
        });
        assert!(
            store(&fixture.base)
                .sessions
                .contains(fixture.id.as_str())
                .unwrap()
        );
        fixture.report(host, nothing());
        let completion = fixture.completion();
        assert!(
            matches!(&completion.reason, EndReason::Failed(message)
                if message.contains("request 2") && message.contains(expected)),
            "{completion:?}"
        );
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        fixture.assert_everything_is_removed();
    }
}

/// The owner sees the request before the record of the host that wrote it.
#[test]
fn a_request_waits_until_its_host_is_seen() {
    for restarts in [Restarts::WithinAdapter, Restarts::NewAdapter] {
        let mut fixture = Fixture::with(limits(), restarts);
        fixture.claim();
        let host = fixture.unseen_host(1);
        let nonce = fixture.request(&host, 1);
        fixture.assert_unanswered(1);
        fixture.register(&host);
        let _streams = fixture.run_requested(&host, 1, nonce, GONE);
        fixture.notice(EditorEvent::Disconnecting);
        fixture.report(host, nothing());
        assert_eq!(fixture.completion().reason, EndReason::Finished);
    }

    // The record never comes.
    let fixture = Fixture::new(Limits {
        decide: Duration::from_millis(200),
        ..limits()
    });
    fixture.claim();
    let host = fixture.unseen_host(1);
    let nonce = fixture.request(&host, 1);
    let message = fixture.refusal(1, &nonce);
    assert!(message.contains("did not register in time"), "{message}");
    drop(host);
    let completion = fixture.completion();
    assert!(matches!(completion.reason, EndReason::Failed(reason) if reason.contains(&message)));
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
}

/// The editor replaces the adapter for every Restart. Request 2 gets no run, because the user
/// restarts once more. Run 3 starts when nothing of both adapters before it runs any more, and
/// what is shown and kept under a number belongs to that run.
#[test]
fn replaced_adapters_get_the_runs_of_their_own_requests() {
    let mut fixture = Fixture::with(limits(), Restarts::NewAdapter);
    fixture.claim();
    let first = fixture.host(1);
    let (mut old_out, _old_err) = fixture.run(&first, 1, GONE);
    old_out.write_all(b"one").unwrap();
    until("output of the first run", || {
        (fixture.output(1, Stream::Stdout)? == b"one").then_some(())
    });

    // The host and its request are there before the announcement of the Restart.
    let second = fixture.host(2);
    let refused = fixture.request(&second, 2);
    fixture.assert_unanswered(2);
    fixture.notice_about(1, EditorEvent::RestartRequested { restarts: 0 });
    fixture.assert_unanswered(2);
    fixture.notice_about(2, EditorEvent::RestartRequested { restarts: 0 });
    assert_eq!(fixture.refusal(2, &refused), "the program is restarted");

    let third = fixture.host(3);
    let nonce = fixture.request(&third, 3);
    fixture.report(first, nothing());
    fixture.assert_unanswered(3);
    fixture.report(second, nothing());
    let (mut out, _err) = fixture.run_requested(&third, 3, nonce, GONE);
    let _ = old_out.write_all(b" late");
    out.write_all(b"three").unwrap();
    until("output of the third run", || {
        (fixture.output(3, Stream::Stdout)? == b"three").then_some(())
    });
    assert_eq!(fixture.output(1, Stream::Stdout).unwrap(), b"one");
    assert_eq!(fixture.output(2, Stream::Stdout), None);

    for (start, exit_code) in [(1, 7), (2, 8), (3, 9)] {
        let event = EditorEvent::Exited {
            restarts: 0,
            exit_code,
        };
        fixture.notice_about(start, event);
    }
    fixture.notice_about(3, EditorEvent::Disconnecting);
    fixture.report(third, nothing());
    let mut runs = Vec::new();
    let completion = until("the end", || {
        match fixture.handle.next_event(Duration::from_millis(10)) {
            Some(Event::Completed(completion)) => return Some(completion),
            Some(Event::Started { generation, .. }) => runs.push((generation.0, None)),
            Some(Event::Exited {
                generation,
                exit_code,
            }) => runs.push((generation.0, Some(exit_code))),
            _ => {}
        }
        None
    });
    assert_eq!(runs, [(1, None), (3, None), (3, Some(9))]);
    assert_eq!(
        completion,
        Completion {
            reason: EndReason::Finished,
            reclaim: Reclaim::Reclaimed
        }
    );
    fixture.assert_everything_is_removed();
}

/// The same request file of an adapter that was replaced, read only after the next one came.
#[test]
fn a_late_request_of_a_replaced_adapter_does_not_stop_the_next_one() {
    let mut fixture = Fixture::with(limits(), Restarts::NewAdapter);
    fixture.claim();
    let first = fixture.host(1);
    let _first = fixture.run(&first, 1, GONE);
    fixture.notice_about(1, EditorEvent::RestartRequested { restarts: 0 });
    let second = fixture.host(2);
    std::thread::sleep(10 * POLL);
    let late = fixture.request(&first, 2);
    assert_eq!(fixture.refusal(2, &late), "the program is restarted");
    // Nor does one with another nonce.
    let foreign = Host {
        adapter: AdapterInstanceId(2),
        nonce: Nonce::random().unwrap(),
        _lock: FileLock::create(&fixture.base.join("unused.lock")).unwrap(),
    };
    let wrong = fixture.request(&foreign, 3);
    let message = fixture.refusal(3, &wrong);
    assert!(message.contains("key of its debug adapter"), "{message}");
    let nonce = fixture.request(&second, 4);
    fixture.report(first, nothing());
    let _second = fixture.run_requested(&second, 4, nonce, GONE);
    fixture.notice_about(2, EditorEvent::Disconnecting);
    fixture.report(second, nothing());
    assert_eq!(fixture.completion().reason, EndReason::Finished);
}

#[test]
fn an_editor_that_ignores_the_request_to_stop_is_not_needed() {
    let fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    until("the claim", || {
        (fixture.event() == Event::Claimed).then_some(())
    });
    fixture.handle.end_handle().end();
    until("the request to stop", || {
        fixture.files.root.contains(STOP).unwrap().then_some(())
    });
    until("the released lock", || {
        fixture.owner_lock_is_free().then_some(())
    });
    fixture.report(host, nothing());
    assert_eq!(
        fixture.completion(),
        Completion {
            reason: EndReason::Requested,
            reclaim: Reclaim::Reclaimed
        }
    );
    fixture.assert_everything_is_removed();
}

#[test]
fn a_forced_end_does_not_wait_for_the_editor() {
    let fixture = Fixture::new(Limits {
        stop: Duration::from_secs(3600),
        ..limits()
    });
    fixture.claim();
    let host = fixture.host(1);
    until("the claim", || {
        (fixture.event() == Event::Claimed).then_some(())
    });
    fixture.handle.end_handle().force();
    until("the released lock", || {
        fixture.owner_lock_is_free().then_some(())
    });
    fixture.report(host, nothing());
    assert_eq!(fixture.completion().reason, EndReason::Requested);
}

/// A host whose program is still being created when the session ends waits for the launch hook
/// until the time for the launch is over (R3-1 of DBG1_REVIEW_R3.md). The owner waits for that
/// host as long, so that a host that confirms the end late still counts.
#[test]
fn the_owner_waits_for_a_host_whose_program_is_still_created() {
    let fixture = Fixture::new(Limits {
        launch: Duration::from_secs(3),
        report: Duration::from_millis(100),
        ..limits()
    });
    fixture.claim();
    let host = fixture.host(1);
    let nonce = fixture.request(&host, 1);
    let ready = fixture.read::<Ready>(1, "ready");
    assert_eq!(ready.nonce, nonce);
    let started = Instant::now();
    fixture.handle.end_handle().force();
    // Longer than the owner waits for a host otherwise (`LATE_HOST_LIMIT`).
    std::thread::sleep(Duration::from_secs(6));
    assert!(
        !fixture
            .handle
            .events
            .try_iter()
            .any(|event| matches!(event, Event::Completed(_))),
        "the owner did not wait"
    );
    // The program was created and ended, and the host confirmed it.
    fixture.fail(1, nonce, "the debug adapter is ending");
    fixture.report(host, nothing());
    assert_eq!(
        fixture.completion(),
        Completion {
            reason: EndReason::Requested,
            reclaim: Reclaim::Reclaimed
        }
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    fixture.assert_everything_is_removed();
}

/// Without a program that is being created, the owner waits for a host as long as before.
#[test]
fn the_owner_waits_as_before_for_a_host_without_a_launch() {
    let fixture = Fixture::new(Limits {
        report: Duration::from_millis(100),
        ..limits()
    });
    fixture.claim();
    let host = fixture.host(1);
    let _streams = fixture.run(&host, 1, GONE);
    let started = Instant::now();
    fixture.handle.end_handle().force();
    let completion = fixture.completion();
    let waited = started.elapsed();
    assert!(waited < Duration::from_secs(8), "{waited:?}");
    let Reclaim::Unconfirmed { detail, .. } = completion.reclaim else {
        panic!("the host never reported: {completion:?}");
    };
    assert!(detail.contains("host has not finished"), "{detail}");
    drop(host);
}

/// The editor disconnected, but its adapter stays, so atc gives the owner lock up. That is all
/// that the host can tell about the end.
#[test]
fn an_adapter_that_stays_after_the_editor_disconnected_is_ended_without_a_failure() {
    let complete = |failure: Option<&str>, end: Option<AdapterEnd>| {
        let mut fixture = Fixture::new(Limits {
            disconnect: Duration::from_millis(200),
            ..limits()
        });
        fixture.claim();
        let host = fixture.host(1);
        let _streams = fixture.run(&host, 1, GONE);
        let nonce = fixture.read::<Go>(1, "go").nonce;
        fixture.notice(EditorEvent::Disconnecting);
        fixture.notice(EditorEvent::Ended);
        until("the released lock", || {
            fixture.owner_lock_is_free().then_some(())
        });
        if let Some(message) = failure {
            fixture.fail(1, nonce, message);
        }
        let end = end.unwrap_or(AdapterEnd::Stopped {
            cause: bridge::StopCause::OwnerGone,
        });
        fixture.report_end(host, end, nothing());
        let completion = fixture.completion();
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        completion.reason
    };
    assert_eq!(complete(None, None), EndReason::Finished);
    assert_eq!(
        complete(Some("no answer in time"), None),
        EndReason::LaunchFailed("no answer in time".into())
    );
    assert!(matches!(
        complete(None, Some(AdapterEnd::Signalled { signal: 6 })),
        EndReason::AdapterFailed(_)
    ));
}

/// `lldb-dap` ends in order after its debug server crashed. Only the exit code tells.
#[test]
fn a_program_that_the_debugger_lost_is_a_failure() {
    for (exit_code, is_failure) in [(-1, true), (255, false), (1, false)] {
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let host = fixture.host(1);
        let _streams = fixture.run(&host, 1, GONE);
        fixture.notice(EditorEvent::Exited {
            restarts: 0,
            exit_code,
        });
        fixture.notice(EditorEvent::Disconnecting);
        let shown = until("what happened", || match fixture.handle.next_event(POLL) {
            Some(event @ (Event::Exited { .. } | Event::Stopping)) => Some(event),
            _ => None,
        });
        assert_eq!(shown == Event::Stopping, is_failure, "{shown:?}");
        fixture.report(host, nothing());
        let completion = fixture.completion();
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        assert_eq!(
            completion.reason,
            if is_failure {
                EndReason::AdapterFailed("it lost the connection to the program".into())
            } else {
                EndReason::Finished
            }
        );
    }
}

/// One half of the guard disappeared, so the other half ended the program and wrote this down.
#[test]
fn a_program_that_its_guard_ended_is_a_failure() {
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let _first = fixture.run(&host, 1, GONE);
    let first = fixture.read::<Go>(1, "go").nonce;
    let _second = fixture.run(&host, 2, GONE);
    let second = fixture.read::<Go>(2, "go").nonce;
    let write = |number, nonce: &Nonce| {
        let record = Unguarded {
            nonce: nonce.clone(),
        };
        let name = numbered(number, "unguarded");
        fixture.files.generations.publish(&name, &record).unwrap();
        name
    };
    // Records of the expired run, or with its nonce, are about nothing that still matters.
    write(1, &first);
    let stale = write(2, &first);
    std::thread::sleep(10 * POLL);
    assert!(!fixture.files.root.contains(STOP).unwrap());
    fixture.files.generations.remove_file(&stale).unwrap();
    write(2, &second);
    until("the end", || {
        fixture.files.root.contains(STOP).unwrap().then_some(())
    });
    fixture.notice(EditorEvent::Exited {
        restarts: 1,
        exit_code: 9,
    });
    fixture.notice(EditorEvent::Disconnecting);
    fixture.report(host, nothing());
    let completion = fixture.completion();
    assert!(
        matches!(&completion.reason, EndReason::Failed(message) if message.contains("guard")),
        "{completion:?}"
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
}

#[test]
fn the_reason_of_the_end_and_what_is_left_do_not_change_each_other() {
    let complete = |end: AdapterEnd, left: Left, run: bool| {
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let host = fixture.host(1);
        let _streams = run.then(|| fixture.run(&host, 1, GONE));
        // The editor reports the same in every case.
        fixture.notice(EditorEvent::Disconnecting);
        fixture.notice(EditorEvent::Ended);
        fixture.report_end(host, end, left);
        fixture.completion()
    };
    let unclear = || Left {
        unclear: vec!["the records are gone".into()],
        ..Left::default()
    };
    let zombies = || Left {
        zombies: vec![GONE],
        ..nothing()
    };
    let crash = || AdapterEnd::Signalled { signal: 9 };
    let in_order = || AdapterEnd::Exited { code: 0 };
    let crashed = EndReason::AdapterFailed("it ended unexpectedly (signal 9)".into());
    let warning = Reclaim::ReclaimedWithWarning {
        zombies: 1,
        files: None,
    };

    let found = complete(crash(), nothing(), true);
    assert_eq!(
        (found.reason, found.reclaim),
        (crashed.clone(), Reclaim::Reclaimed)
    );
    let found = complete(crash(), zombies(), true);
    assert_eq!(
        (found.reason, found.reclaim),
        (crashed.clone(), warning.clone())
    );
    let found = complete(in_order(), zombies(), true);
    assert_eq!(
        (found.reason, found.reclaim),
        (EndReason::Finished, warning)
    );
    let found = complete(crash(), unclear(), true);
    assert_eq!(found.reason, crashed);
    assert!(matches!(found.reclaim, Reclaim::Unconfirmed { .. }));
    let found = complete(in_order(), unclear(), true);
    assert_eq!(found.reason, EndReason::Finished);
    assert!(matches!(found.reclaim, Reclaim::Unconfirmed { detail, .. }
        if detail == "the records are gone"));
    let found = complete(in_order(), nothing(), false);
    assert!(matches!(found.reason, EndReason::LaunchFailed(_)));
    assert_eq!(found.reclaim, Reclaim::Reclaimed);
    let message = "`lldb-dap` was not found".to_owned();
    let end = AdapterEnd::NotStarted {
        message: message.clone(),
    };
    let found = complete(end, nothing(), false);
    assert_eq!(found.reason, EndReason::AdapterNotStarted(Some(message)));
    assert_eq!(found.reclaim, Reclaim::Reclaimed);
}

#[test]
fn a_failure_of_the_hook_is_noticed_before_and_after_the_permission() {
    // The guard does not start. Both streams are connected, but the program may not run.
    let mut fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let nonce = fixture.request(&host, 1);
    let ReadyAnswer::Launch {
        grant: Grant::Files { stdout, stderr, .. },
    } = fixture.read::<Ready>(1, "ready").answer
    else {
        panic!("the generation was refused");
    };
    let _streams = (writer(&stdout.path), writer(&stderr.path));
    let launched = Launched {
        nonce: nonce.clone(),
        process: GONE,
    };
    fixture
        .files
        .generations
        .publish(&numbered(1, "launched"), &launched)
        .unwrap();
    std::thread::sleep(10 * POLL);
    assert!(!fixture.files.generations.contains("1.go.json").unwrap());
    fixture.fail(1, nonce, "the process guard did not start");
    fixture.notice(EditorEvent::Disconnecting);
    fixture.report(host, nothing());
    let mut events = Vec::new();
    let completion = until("the end", || {
        match fixture.handle.next_event(Duration::from_millis(10)) {
            Some(Event::Completed(completion)) => Some(completion),
            event => {
                events.extend(event);
                None
            }
        }
    });
    let expected = EndReason::LaunchFailed("the process guard did not start".into());
    assert_eq!(completion.reason, expected);
    let started = |event: &Event| matches!(event, Event::Started { .. });
    assert!(!events.iter().any(started), "{events:?}");

    // The hook gives up just when the permission arrives, and everything ends at once.
    let fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let _streams = fixture.run(&host, 1, GONE);
    let nonce = fixture.read::<Go>(1, "go").nonce;
    fixture.fail(1, nonce, "atc did not answer in time");
    fixture.report(host, nothing());
    assert_eq!(
        fixture.completion().reason,
        EndReason::LaunchFailed("atc did not answer in time".into())
    );
}

#[test]
fn files_are_kept_while_a_process_runs_and_removed_once_it_is_gone() {
    let fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let adapter = bridge::AdapterProcess { process: GONE };
    fixture
        .files
        .adapters
        .publish(&numbered(1, "process"), &adapter)
        .unwrap();
    let (mut program, process) = running_program();
    let (mut other, seen) = running_program();
    let _streams = fixture.run(&host, 1, process);
    // `seen` is in no other record.
    let left = Left {
        running: vec![process, seen],
        ..Left::default()
    };
    fixture.report(host, left);
    let completion = fixture.completion();
    let Reclaim::Unconfirmed {
        directory: Some(directory),
        detail,
    } = completion.reclaim
    else {
        panic!("two processes still run");
    };
    assert!(detail.contains(&process.pid.to_string()), "{detail}");
    assert!(directory.join(SESSION).exists());
    // The owner is done with the files, and its record stays with them.
    assert!(!fixture.files_are_locked());
    let record = format!("{}.json", fixture.id);
    assert!(store(&fixture.base).live.contains(&record).unwrap());

    // A sweep does not trust the free locks either, and it ends nothing.
    let store = store(&fixture.base);
    for (child, rest) in [(&mut program, process), (&mut other, seen)] {
        let obstacle = sweep(&store).unwrap().obstacle.unwrap();
        assert!(obstacle.may_pass);
        let reason = obstacle.reason;
        assert!(reason.contains(&rest.pid.to_string()), "{reason}");
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert_eq!(sweep(&store).unwrap(), Survey::default());
    fixture.assert_everything_is_removed();
}

#[test]
fn a_host_that_disappears_is_checked_against_its_records() {
    let fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let (mut adapter, process) = running_program();
    fixture
        .files
        .adapters
        .publish(&numbered(1, "process"), &bridge::AdapterProcess { process })
        .unwrap();
    let _streams = fixture.run(&host, 1, GONE);
    drop(host);
    until("the owner to notice", || {
        fixture.owner_lock_is_free().then_some(())
    });
    assert!(
        !fixture
            .handle
            .events
            .try_iter()
            .any(|event| matches!(event, Event::Completed(_))),
        "the adapter still runs"
    );
    // The owner has given up its lock, but it still reads what is left.
    fixture.assert_files_are_kept("while the adapter runs without its host");
    adapter.kill().unwrap();
    adapter.wait().unwrap();
    assert_eq!(
        fixture.completion(),
        Completion {
            reason: EndReason::HostLost,
            reclaim: Reclaim::Reclaimed
        }
    );
    fixture.assert_everything_is_removed();
}

/// The owner holds `files.lock` from the creation of the session until it has removed it,
/// also after it gave up the owner lock, while its hosts still end (R3-3 of DBG1_REVIEW_R3.md).
#[test]
fn the_files_stay_locked_until_the_session_is_removed() {
    let fixture = Fixture::new(limits());
    fixture.assert_files_are_kept("before the claim");
    fixture.claim();
    let host = fixture.host(1);
    until("the claim", || {
        (fixture.event() == Event::Claimed).then_some(())
    });
    fixture.assert_files_are_kept("after the claim");
    let _streams = fixture.run(&host, 1, GONE);
    let _second = fixture.run(&host, 2, GONE);
    fixture.assert_files_are_kept("while the second run runs");
    fixture.handle.end_handle().end();
    until("the released lock", || {
        fixture.owner_lock_is_free().then_some(())
    });
    fixture.assert_files_are_kept("while the host ends");
    // The owner has seen everything end and waits for the store lock to remove the session.
    let store_lock = store(&fixture.base).root.file(Store::LOCK);
    let held = FileLock::wait(&store_lock, WAIT, &|| false).unwrap();
    fixture.report(host, nothing());
    std::thread::sleep(10 * POLL);
    fixture.assert_files_are_kept("while the owner waits to remove the session");
    drop(held);
    assert_eq!(fixture.completion().reclaim, Reclaim::Reclaimed);
    fixture.assert_everything_is_removed();
    begin_within(&store(&fixture.base), Duration::ZERO)
        .0
        .unwrap();
}

/// The program ends because its host did, and the editor reports that as an exit code. The
/// editor can learn of that end only after the owner has ended the session and removed it.
#[test]
fn a_program_that_ends_with_its_host_shows_no_exit_code() {
    let mut exit_codes_written = 0;
    for _ in 0..10 {
        let mut fixture = Fixture::new(limits());
        fixture.claim();
        let host = fixture.host(1);
        let adapter = bridge::AdapterProcess { process: GONE };
        let files = &fixture.files.adapters;
        files.publish(&numbered(1, "process"), &adapter).unwrap();
        let _streams = fixture.run(&host, 1, GONE);
        drop(host);
        exit_codes_written += u32::from(fixture.late_notice(EditorEvent::Exited {
            restarts: 0,
            exit_code: 9,
        }));
        fixture.late_notice(EditorEvent::Disconnecting);
        let completion = until("the end", || {
            match fixture.handle.next_event(Duration::from_millis(10)) {
                Some(Event::Completed(completion)) => Some(completion),
                Some(Event::Exited { .. }) => panic!("it did not end by itself"),
                _ => None,
            }
        });
        assert_eq!(completion.reason, EndReason::HostLost);
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        fixture.assert_everything_is_removed();
    }
    // The case of DBG1_REVIEW_R2.md 2.2 needs an exit code that comes with the end of the host.
    assert!(exit_codes_written > 0, "no exit code reached the session");
}

/// A session without an owner. Returns its ID and its open directory.
fn abandoned(store: &Store) -> (SessionId, SessionDir) {
    let (session, directory, lock) = create(store).unwrap();
    drop(lock);
    (session, directory)
}

fn rewrite_record(directory: &SessionDir, change: impl FnOnce(&mut serde_json::Value)) {
    let mut record = directory
        .root
        .read::<serde_json::Value>(SESSION)
        .unwrap()
        .unwrap();
    change(&mut record);
    directory.root.remove_file(SESSION).unwrap();
    directory.root.publish(SESSION, &record).unwrap();
}

fn start_adapter(directory: &SessionDir) -> FileLock {
    let lock = FileLock::create(&directory.adapters.file("1.lock")).unwrap();
    let started = AdapterStarted {
        protocol: PROTOCOL,
        adapter: AdapterInstanceId(1),
        nonce: Nonce::random().unwrap(),
        start: EditorStart(1),
    };
    directory
        .adapters
        .publish(&numbered(1, "started"), &started)
        .unwrap();
    lock
}

fn classified(store: &Store, session: &SessionId) -> Earlier {
    classify(store, session, &platform::boot_session().unwrap())
}

const OVER: Earlier = Earlier::Over { zombies: 0 };

/// Tries to start a session. Returns the notes for the user as well.
fn begin_within(store: &Store, limit: Duration) -> (Result<NewSession, String>, Vec<String>) {
    let mut notes = Vec::new();
    let result = begin(store, limit, &|| false, &mut |note| {
        notes.push(note.to_owned());
    });
    (result.map_err(|error| error.to_string()), notes)
}

#[test]
fn only_sessions_that_are_over_are_removed() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (live, _live_files, _live_lock) = create(&store).unwrap();
    let (over, _) = abandoned(&store);
    let (unknown, files) = abandoned(&store);
    drop(start_adapter(&files));

    // The system was restarted since then, whatever else the records say or lack.
    let (restarted, files) = abandoned(&store);
    drop(start_adapter(&files));
    rewrite_record(&files, |record| record["boot"] = json!("another boot"));
    let (incomplete, files) = abandoned(&store);
    rewrite_record(&files, |record| record["boot"] = json!("another boot"));
    files.root.remove_child("gen").unwrap();
    files.root.remove_file(SessionDir::OWNER_LOCK).unwrap();

    // Another version may mean something else by the same fields.
    let (foreign, files) = abandoned(&store);
    rewrite_record(&files, |record| {
        record["protocol"] = json!(PROTOCOL + 1);
        record["boot"] = json!("another boot");
    });
    // Nothing of this kind is ever made under this name, so nothing is known about it.
    let empty = SessionId::random().unwrap();
    store.sessions.create_child(empty.as_str()).unwrap();
    store.sessions.create_child("not-a-session").unwrap();
    store
        .requests
        .publish(&format!("{over}.json"), &json!({}))
        .unwrap();

    assert_eq!(classified(&store, &live), Earlier::Owned);
    for session in [&over, &restarted, &incomplete] {
        assert_eq!(classified(&store, session), OVER);
    }
    for (session, after) in [
        (&unknown, AfterRestart::Removed),
        (&foreign, AfterRestart::Kept),
        (&empty, AfterRestart::Kept),
    ] {
        let found = classified(&store, session);
        assert!(
            matches!(&found, Earlier::Unconfirmed { may_pass: false, after_restart, .. }
                if *after_restart == after),
            "{found:?}"
        );
    }
    let survey = sweep(&store).unwrap();
    assert!(survey.obstacle.is_some());
    assert!(survey.notes.is_empty(), "{:?}", survey.notes);
    let mut kept = [&live, &unknown, &foreign, &empty]
        .map(ToString::to_string)
        .to_vec();
    kept.push("not-a-session".into());
    kept.sort();
    assert_eq!(store.sessions.names().unwrap(), kept);
    assert!(store.requests.names().unwrap().is_empty());
}

#[test]
fn a_session_that_is_still_built_is_kept_until_the_compiler_has_ended() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (session, directory) = abandoned(&store);
    let path = directory.root.file(SessionDir::BUILD_LOCK);
    let build = FileLock::create_for_children(&path).unwrap();
    let late = directory.program.file("main");
    let go = temp.path().join("go");
    // A compiler whose atc was killed: it still writes its result.
    let mut compiler = Program::new("/bin/sh")
        .args([
            "-c",
            "while [ ! -e \"$0\" ]; do /bin/sleep 0.02; done; : > \"$1\"",
        ])
        .args([&go, &late])
        .spawn()
        .unwrap();
    drop(build);
    assert_eq!(classified(&store, &session), Earlier::Building);
    // It does not stop a new session.
    let mut notes = Vec::new();
    let (next, _, lock) = begin(&store, Duration::ZERO, &|| false, &mut |note| {
        notes.push(note.to_owned());
    })
    .unwrap();
    assert!(notes[0].contains("its build still runs"), "{notes:?}");
    drop(lock);
    std::fs::write(&go, "").unwrap();
    assert!(compiler.wait().unwrap().success());
    assert!(late.exists(), "its directory was still there");
    assert_eq!(classified(&store, &session), OVER);
    assert_eq!(sweep(&store).unwrap(), Survey::default());
    assert!(!store.sessions.contains(next.as_str()).unwrap());
    assert!(store.sessions.names().unwrap().is_empty());
}

/// atc can end at every step of a creation. What it leaves never stops a later session, and
/// nothing else takes it for a session to run.
#[test]
fn an_interrupted_creation_leaves_nothing_that_counts() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    // Before it was published.
    let early = SessionId::random().unwrap();
    drop(SessionDir::create(&store.partial, &early).unwrap());
    // After it was published, before it was locked.
    let late = SessionId::random().unwrap();
    store
        .publish_session(&late, SESSION, &session_record(&late).unwrap())
        .unwrap();
    assert!(claimable(&store, &late).is_err());
    assert_eq!(classified(&store, &late), OVER);
    // Between the two locks: the process has ended, so neither is held.
    let between = SessionId::random().unwrap();
    store
        .publish_session(&between, SESSION, &session_record(&between).unwrap())
        .unwrap();
    let files = SessionDir::open(&store.sessions, &between).unwrap();
    drop(FileLock::take(&files.owner_lock()).unwrap());
    drop(files);
    assert_eq!(classified(&store, &between), OVER);

    let (result, notes) = begin_within(&store, Duration::ZERO);
    let (next, ..) = result.unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(store.sessions.names().unwrap(), [next.to_string()]);
    assert!(store.partial.names().unwrap().is_empty());
}

/// A creation holds the store lock until the session is locked, so whoever looks at it in
/// between only finds it locked.
#[test]
fn a_session_is_locked_before_anyone_else_sees_it() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().to_path_buf();
    let store = store(&base);
    let held = FileLock::wait(&store.root.file(Store::LOCK), WAIT, &|| false).unwrap();
    let session = SessionId::random().unwrap();
    store
        .publish_session(&session, SESSION, &session_record(&session).unwrap())
        .unwrap();
    let other = std::thread::spawn(move || begin_within(&self::store(&base), WAIT).0.map(|_| ()));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!other.is_finished(), "it waits for the store lock");
    let (_files, _locks) = lock_session(&store, &session).unwrap();
    drop(held);
    let error = other.join().unwrap().unwrap_err();
    assert!(
        error.contains("another debug session is running"),
        "{error}"
    );
    assert_eq!(store.sessions.names().unwrap(), [session.to_string()]);
}

#[test]
fn of_starts_at_the_same_time_one_makes_a_session() {
    for _ in 0..10 {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().to_path_buf();
        drop(store(&base));
        let starts = (0..8)
            .map(|_| {
                let base = base.clone();
                std::thread::spawn(move || {
                    let store = store(&base);
                    let result = begin(&store, Duration::ZERO, &|| false, &mut |_| {});
                    result.map(|(session, _, locks)| (session, locks))
                })
            })
            .collect::<Vec<_>>();
        let results = starts
            .into_iter()
            .map(|start| start.join().unwrap())
            .collect::<Vec<_>>();
        let made = results.iter().filter_map(|result| result.as_ref().ok());
        let made = made
            .map(|(session, _)| session.to_string())
            .collect::<Vec<_>>();
        assert_eq!(made.len(), 1, "{results:?}");
        for error in results.iter().filter_map(|result| result.as_ref().err()) {
            let error = error.to_string();
            assert!(
                error.contains("another debug session is running"),
                "{error}"
            );
        }
        let store = store(&base);
        assert_eq!(store.sessions.names().unwrap(), made);
        assert!(store.partial.names().unwrap().is_empty());
    }
}

#[test]
fn a_second_session_is_refused_while_one_has_an_owner() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let begin = || begin(&store, Duration::from_secs(30), &|| false, &mut |_| {});
    let (_, _files, lock) = begin().unwrap();
    let error = begin().unwrap_err();
    assert!(
        error
            .to_string()
            .contains("another debug session is running")
    );
    drop(lock);
    begin().unwrap();
    assert_eq!(store.sessions.names().unwrap().len(), 1);
}

#[test]
fn a_session_waits_for_an_earlier_one_that_is_being_ended() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (earlier, files) = abandoned(&store);
    let host = start_adapter(&files);
    let begin = |limit, is_cancelled: &dyn Fn() -> bool| {
        let mut notes = Vec::new();
        let result = begin(&store, limit, is_cancelled, &mut |note| {
            notes.push(note.to_owned());
        });
        (result, notes)
    };
    let waiting = "waiting for an earlier debug session to end";

    let (result, notes) = begin(Duration::from_millis(250), &|| false);
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("an earlier debug session has not ended yet"),
        "{error}"
    );
    assert!(error.contains("adapter host"), "{error}");
    assert_eq!(notes, [waiting]);

    // It can be given up, and other users of the directory are not held up meanwhile.
    let asked = std::cell::Cell::new(0);
    let (result, _) = begin(Duration::from_secs(60), &|| {
        asked.set(asked.get() + 1);
        asked.get() > 2
    });
    assert!(matches!(result, Err(DebuggerError::Cancelled)));
    assert_eq!(store.sessions.names().unwrap(), [earlier.to_string()]);

    // The host reports that everything ended. What it found decides, not its free lock.
    let nonce = files
        .adapters
        .read::<AdapterStarted>("1.started.json")
        .unwrap()
        .unwrap()
        .nonce;
    let host = std::cell::Cell::new(Some(host));
    let (result, notes) = begin(Duration::from_secs(60), &|| {
        if let Some(host) = host.take() {
            let result = AdapterResult {
                nonce: nonce.clone(),
                end: AdapterEnd::Exited { code: 0 },
                left: nothing(),
            };
            files.adapters.publish("1.result.json", &result).unwrap();
            drop(host);
        }
        false
    });
    let (next, ..) = result.unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(store.sessions.names().unwrap(), [next.to_string()]);
}

#[test]
fn a_session_is_refused_while_a_program_of_an_earlier_one_runs() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (_, files) = abandoned(&store);
    drop(start_adapter(&files));
    let (mut adapter, process) = running_program();
    files
        .adapters
        .publish("1.process.json", &bridge::AdapterProcess { process })
        .unwrap();
    let begin = || begin(&store, Duration::ZERO, &|| false, &mut |_| {});
    let error = begin().unwrap_err().to_string();
    assert!(
        error.contains(&format!("still running: process {}", process.pid)),
        "{error}"
    );
    assert!(adapter.try_wait().unwrap().is_none(), "it was not ended");
    adapter.kill().unwrap();
    adapter.wait().unwrap();
    begin().unwrap();
}

/// The program ended and left its descendants in its group, and nobody ended them.
#[test]
fn a_session_is_refused_while_descendants_of_an_earlier_program_run() {
    let fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let mut program = Program::new("/bin/sh")
        .args(["-c", "/bin/sleep 60 & echo $!; read line"])
        .process_group(0)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(program.stdout.as_mut().unwrap()),
        &mut line,
    )
    .unwrap();
    let descendant = platform::identify(line.trim().parse().unwrap())
        .unwrap()
        .unwrap();
    let process = platform::identify(program.id() as i32).unwrap().unwrap();
    let _streams = fixture.run(&host, 1, process);
    drop(program.stdin.take());
    program.wait().unwrap();
    // What the host of such a session finds and writes.
    let left = Left {
        running: vec![descendant],
        ..Left::default()
    };
    let adapter = bridge::AdapterProcess { process: GONE };
    let files = &fixture.files.adapters;
    files.publish(&numbered(1, "process"), &adapter).unwrap();
    fixture.report(host, left);
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished);
    assert!(matches!(completion.reclaim, Reclaim::Unconfirmed { .. }));

    let store = store(&fixture.base);
    let (result, notes) = begin_within(&store, Duration::from_millis(150));
    let error = result.unwrap_err();
    assert!(error.contains(&descendant.pid.to_string()), "{error}");
    assert!(error.contains("has not ended yet"), "{error}");
    assert_eq!(notes, ["waiting for an earlier debug session to end"]);
    assert_eq!(
        platform::identify(descendant.pid).unwrap(),
        Some(descendant)
    );
    assert_eq!(store.sessions.names().unwrap(), [fixture.id.to_string()]);

    // SAFETY: plain system call. The process was identified just above.
    unsafe { libc::kill(descendant.pid, libc::SIGKILL) };
    let (next, ..) = begin_within(&store, WAIT).0.unwrap();
    assert_eq!(store.sessions.names().unwrap(), [next.to_string()]);
}

#[test]
fn a_session_is_refused_while_the_end_of_an_earlier_one_is_not_confirmed() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let refused = |limit| {
        let (result, notes) = begin_within(&store, limit);
        let error = result.unwrap_err();
        assert!(error.contains("not confirmed to have ended"), "{error}");
        assert!(error.contains("estart macOS"), "{error}");
        (error, notes)
    };
    // Everything of it, its record too: without the record, the missing directory would stop
    // new sessions (R3-2).
    let forget = |session: &SessionId| {
        store.sessions.remove_child(session.as_str()).unwrap();
        store.live.remove_file(&format!("{session}.json")).unwrap();
    };

    // Another version of atc made it, whatever its files seem to say. Waiting is in vain. After
    // a restart nothing of it can run, but this version does not recognize it then either.
    let (foreign, files) = abandoned(&store);
    let host = start_adapter(&files);
    rewrite_record(&files, |record| record["protocol"] = json!(PROTOCOL + 1));
    for host in [Some(host), None] {
        let (error, notes) = refused(WAIT);
        assert!(error.contains("another version of atc"), "{error}");
        assert!(error.contains("after the restart, remove them yourself"));
        assert!(error.contains(&foreign.to_string()), "{error}");
        assert!(notes.is_empty(), "{notes:?}");
        drop(host);
    }
    assert_eq!(store.sessions.names().unwrap(), [foreign.to_string()]);
    forget(&foreign);

    // The adapter disappeared while it was creating the program.
    let (launching, files) = abandoned(&store);
    drop(start_adapter(&files));
    let nonce = Nonce::random().unwrap();
    let request = GenerationRequest {
        session: launching.clone(),
        adapter: AdapterInstanceId(1),
        adapter_nonce: nonce.clone(),
        generation: ExecutionGeneration::FIRST,
        nonce: nonce.clone(),
    };
    let file = reference(&files.owner_lock()).unwrap();
    let ready = Ready {
        session: launching.clone(),
        adapter: AdapterInstanceId(1),
        generation: ExecutionGeneration::FIRST,
        nonce,
        answer: ReadyAnswer::Launch {
            grant: Grant::Files {
                stdin: file.clone(),
                stdout: file.clone(),
                stderr: file,
                cwd: "/".into(),
            },
        },
    };
    files
        .generations
        .publish("1.request.json", &request)
        .unwrap();
    files.generations.publish("1.ready.json", &ready).unwrap();
    let process = bridge::AdapterProcess { process: GONE };
    files.adapters.publish("1.process.json", &process).unwrap();
    let (error, notes) = refused(WAIT);
    assert!(
        error.contains("while it was starting the program"),
        "{error}"
    );
    assert!(notes.is_empty(), "{notes:?}");
    // The system was restarted.
    rewrite_record(&files, |record| record["boot"] = json!("another boot"));
    let (next, ..) = begin_within(&store, Duration::ZERO).0.unwrap();
    assert_eq!(store.sessions.names().unwrap(), [next.to_string()]);
    forget(&next);

    // A lookup that fails can succeed later, so it is repeated. Process 1 belongs to another
    // user.
    let (_, files) = abandoned(&store);
    drop(start_adapter(&files));
    let process = bridge::AdapterProcess {
        process: ProcessId { pid: 1, ..GONE },
    };
    files.adapters.publish("1.process.json", &process).unwrap();
    let (error, notes) = refused(Duration::from_millis(150));
    assert!(error.contains("cannot be looked up"), "{error}");
    assert_eq!(notes, ["waiting for an earlier debug session to end"]);
}

#[test]
fn what_does_not_run_does_not_stop_a_new_session() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (_, files) = abandoned(&store);
    drop(start_adapter(&files));
    let started = files.adapters.read::<AdapterStarted>("1.started.json");
    let result = AdapterResult {
        nonce: started.unwrap().unwrap().nonce,
        end: AdapterEnd::Exited { code: 0 },
        left: Left {
            zombies: vec![GONE],
            ..nothing()
        },
    };
    files.adapters.publish("1.result.json", &result).unwrap();
    // Its files cannot be removed.
    files.io.create_file("1.out", b"").unwrap();
    let io = files.io.path().to_path_buf();
    let mode = |path: &Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(&io, 0o500);
    let (result, notes) = begin_within(&store, Duration::ZERO);
    let (next, _, locks) = result.unwrap();
    assert!(notes[0].contains("1 ended process(es)"), "{notes:?}");
    assert!(notes[1].contains("files of an earlier session are left"));
    assert_eq!(store.sessions.names().unwrap(), [next.to_string()]);

    drop(locks);
    let left = store.partial.names().unwrap();
    mode(&store.partial.file(&left[0]).join("io"), 0o700);
    assert_eq!(sweep(&store).unwrap(), Survey::default());
    assert!(store.partial.names().unwrap().is_empty());
}

/// The owner lock is given up to end the processes. The owner still needs the files then.
#[test]
fn files_are_not_removed_while_the_former_owner_uses_them() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (earlier, files, mut locks) = create(&store).unwrap();
    locks.owner = None;
    assert!(!is_locked(&files.owner_lock()).unwrap());
    // Everything has ended, but the owner has not seen that yet.
    let (result, _) = begin_within(&store, Duration::from_millis(150));
    let error = result.unwrap_err();
    assert!(
        error.contains("its atc process has not finished"),
        "{error}"
    );
    assert_eq!(store.sessions.names().unwrap(), [earlier.to_string()]);
    assert!(remove_session(&store, &earlier, locks).is_ok());
    let (next, ..) = begin_within(&store, Duration::ZERO).0.unwrap();

    // It is killed instead.
    assert_eq!(classified(&store, &next), OVER);
}

#[test]
fn an_end_that_another_session_waits_for_is_not_disturbed() {
    for _ in 0..20 {
        let fixture = Fixture::new(limits());
        fixture.claim();
        let host = fixture.host(1);
        let _streams = fixture.run(&host, 1, GONE);
        let base = fixture.base.clone();
        fixture.handle.end_handle().force();
        until("the released lock", || {
            fixture.owner_lock_is_free().then_some(())
        });
        let next = std::thread::spawn(move || begin_within(&store(&base), WAIT).0.map(|_| ()));
        std::thread::sleep(Duration::from_millis(30));
        let started = Instant::now();
        fixture.report_end(
            host,
            AdapterEnd::Stopped {
                cause: bridge::StopCause::OwnerGone,
            },
            nothing(),
        );
        assert_eq!(
            fixture.completion(),
            Completion {
                reason: EndReason::Requested,
                reclaim: Reclaim::Reclaimed
            }
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        next.join().unwrap().unwrap();
    }
}

/// Files that disappear tell nothing, and later sessions learn that too.
#[test]
fn lost_records_never_prove_that_the_processes_ended() {
    type Lose = fn(&Fixture);
    let remove = |fixture: &Fixture, name: &str| {
        std::fs::remove_file(fixture.files.root.path().join(name)).unwrap();
    };
    let cases: [(&str, Lose, bool); 3] = [
        (
            "the session",
            |fixture| std::fs::remove_dir_all(fixture.files.root.path()).unwrap(),
            false,
        ),
        (
            "the state directory",
            |fixture| std::fs::remove_dir_all(&fixture.base).unwrap(),
            false,
        ),
        (
            "its adapters",
            |fixture| std::fs::remove_dir_all(fixture.files.adapters.path()).unwrap(),
            false,
        ),
    ];
    let names = [
        "session.json",
        "adapters/1.lock",
        "adapters/1.started.json",
        "gen/1.request.json",
        "gen/1.ready.json",
        "gen/1.launched.json",
        "gen/1.guard.json",
    ];
    let check = |what: &str, lose: &dyn Fn(&Fixture), reports: bool| {
        let fixture = Fixture::new(Limits {
            report: Duration::from_millis(100),
            ..limits()
        });
        fixture.claim();
        let host = fixture.host(1);
        let _streams = fixture.run(&host, 1, GONE);
        lose(&fixture);
        if reports {
            fixture.report(host, nothing());
        } else {
            drop(host);
        }
        let completion = fixture.completion();
        let Reclaim::Unconfirmed {
            directory: Some(directory),
            detail,
        } = completion.reclaim
        else {
            panic!("{what}: {completion:?}");
        };
        assert!(detail.contains("disappeared"), "{what}: {detail}");
        let store = store(&fixture.base);
        assert_eq!(directory, store.sessions.file(fixture.id.as_str()));
        let error = begin_within(&store, Duration::ZERO).0.unwrap_err();
        assert!(error.contains("not confirmed to have ended"), "{what}");
        assert!(error.contains("disappeared"), "{what}: {error}");
        // After a restart it is an ordinary old session.
        let files = store.sessions.open_child(fixture.id.as_str()).unwrap();
        let mut record = SessionRecord::read(&files).unwrap();
        record.boot = "another boot".into();
        files.remove_file(SESSION).unwrap();
        files.publish(SESSION, &record).unwrap();
        begin_within(&store, Duration::ZERO).0.unwrap();
        assert!(!directory.exists());
    };
    for (what, lose, reports) in cases {
        check(what, &lose, reports);
    }
    for name in names {
        let reports = !name.starts_with("adapters/1.lock");
        check(name, &|fixture| remove(fixture, name), reports);
    }
}

/// A session directory that is removed from outside cannot show any more that its processes
/// ended. The record of the session in the state directory stops new sessions meanwhile: before
/// its owner notices, also if the owner is killed and never says what was lost, and until the
/// system restarts (R3-2 of DBG1_REVIEW_R3.md).
#[test]
fn a_session_whose_directory_disappears_stops_new_ones_until_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let refused = |what: &str| {
        let (result, notes) = begin_within(&store, Duration::ZERO);
        let error = result.unwrap_err();
        assert!(
            error.contains("not confirmed to have ended"),
            "{what}: {error}"
        );
        assert!(error.contains("disappeared"), "{what}: {error}");
        assert!(error.contains("estart macOS"), "{what}: {error}");
        assert!(notes.is_empty(), "{what}: {notes:?}");
    };
    // Its owner holds its locks, and a host runs.
    let (session, files, locks) = create(&store).unwrap();
    let host = start_adapter(&files);
    std::fs::remove_dir_all(files.root.path()).unwrap();
    drop(files);
    refused("while its owner runs");
    // The owner and the host are killed: nobody writes `lost.json`.
    drop(locks);
    drop(host);
    refused("without its owner");
    assert!(store.sessions.names().unwrap().is_empty());

    // After a restart nothing of it can run, and the record goes.
    let name = format!("{session}.json");
    let mut record = SessionRecord::read_from(&store.live, &name).unwrap();
    record.boot = "another boot".into();
    store.live.remove_file(&name).unwrap();
    store.live.publish(&name, &record).unwrap();
    let (result, notes) = begin_within(&store, Duration::ZERO);
    let (next, ..) = result.unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(store.live.names().unwrap(), [format!("{next}.json")]);
}

/// The record follows the directory: a session with its directory is judged by that alone, and
/// what is removed takes its record along. A record that cannot be read, or that names another
/// session, cannot tell when its session was made, so it is kept and its place is shown.
#[test]
fn records_of_sessions_are_trusted_only_for_what_they_can_tell() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let (over, _) = abandoned(&store);
    assert!(store.live.contains(&format!("{over}.json")).unwrap());
    store.live.create_file("not-a-session.json", b"{").unwrap();
    store.live.create_file(".interrupted.tmp", b"").unwrap();
    assert_eq!(sweep(&store).unwrap(), Survey::default());
    assert!(store.sessions.names().unwrap().is_empty());
    assert_eq!(
        store.live.names().unwrap(),
        [".interrupted.tmp", "not-a-session.json"]
    );

    // A link is not followed, whatever it names.
    let linked = format!("{}.json", SessionId::random().unwrap());
    std::os::unix::fs::symlink(store.sessions.path(), store.live.file(&linked)).unwrap();
    let reason = sweep(&store).unwrap().obstacle.unwrap().reason;
    assert!(
        reason.contains("remove them yourself") && reason.contains(&linked),
        "{reason}"
    );
    store.live.remove_file(&linked).unwrap();

    let other = SessionId::random().unwrap();
    let foreign = serde_json::to_vec(&session_record(&other).unwrap()).unwrap();
    let newer = format!(
        r#"{{"protocol":{},"session":"x","boot":"b"}}"#,
        PROTOCOL + 1
    );
    for contents in [b"{".as_slice(), newer.as_bytes(), &foreign] {
        let session = SessionId::random().unwrap();
        let name = format!("{session}.json");
        store.live.create_file(&name, contents).unwrap();
        let obstacle = sweep(&store).unwrap().obstacle.unwrap();
        assert!(!obstacle.may_pass);
        let reason = obstacle.reason;
        assert!(reason.contains("not confirmed to have ended"), "{reason}");
        assert!(reason.contains("remove them yourself"), "{reason}");
        assert!(reason.contains(&name), "{reason}");
        assert!(store.live.contains(&name).unwrap());
        store.live.remove_file(&name).unwrap();
    }
}

/// Without its record, a session could not be noticed once its directory is gone, so it does
/// not start, and nothing of it is left.
#[test]
fn a_session_whose_record_cannot_be_made_does_not_start() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let live = store.live.path().to_path_buf();
    std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o500)).unwrap();
    let (result, _) = begin_within(&store, Duration::ZERO);
    std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(result.is_err());
    assert!(store.sessions.names().unwrap().is_empty());
    assert!(store.partial.names().unwrap().is_empty());
    assert!(store.live.names().unwrap().is_empty());
    begin_within(&store, Duration::ZERO).0.unwrap();
}

#[test]
fn a_busy_state_directory_does_not_hold_atc_forever() {
    let temp = tempfile::tempdir().unwrap();
    let store = store(temp.path());
    let held = FileLock::wait(&store.root.file(Store::LOCK), WAIT, &|| false).unwrap();
    let result = begin(&store, Duration::ZERO, &|| true, &mut |_| {});
    assert!(matches!(result, Err(DebuggerError::Cancelled)));
    let result = begin(&store, Duration::ZERO, &|| false, &mut |_| {});
    assert!(matches!(result, Err(DebuggerError::Busy(message)) if message.contains("busy")));
    drop(held);
}

#[test]
fn a_session_whose_files_cannot_be_removed_yet_has_still_ended() {
    let fixture = Fixture::new(limits());
    fixture.claim();
    let host = fixture.host(1);
    let _streams = fixture.run(&host, 1, GONE);
    let store = store(&fixture.base);
    let held = FileLock::wait(&store.root.file(Store::LOCK), WAIT, &|| false).unwrap();
    fixture.report(host, nothing());
    let completion = fixture.completion();
    assert_eq!(completion.reason, EndReason::Finished);
    assert!(matches!(
        completion.reclaim,
        Reclaim::ReclaimedWithWarning { zombies: 0, files: Some(message) } if message.contains("busy")
    ));
    drop(held);
    assert_eq!(sweep(&store).unwrap(), Survey::default());
    fixture.assert_everything_is_removed();
}

/// The editor reports the end of its debug session at any moment, also while the files are
/// removed. It uses paths, as the extension does.
#[test]
fn a_late_notice_of_the_editor_does_not_disturb_the_end() {
    for _ in 0..20 {
        let fixture = Fixture::new(limits());
        fixture.claim();
        let host = fixture.host(1);
        let _streams = fixture.run(&host, 1, GONE);
        let status = fixture.files.status.path().to_path_buf();
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let is_finished = Arc::clone(&finished);
        let editor = std::thread::spawn(move || {
            while !is_finished.load(std::sync::atomic::Ordering::SeqCst) {
                let temporary = status.join(".x.tmp");
                if std::fs::write(&temporary, "{\"event\":\"ended\"}").is_ok() {
                    let _ = std::fs::hard_link(&temporary, status.join("1.json"));
                    let _ = std::fs::remove_file(&temporary);
                }
            }
        });
        fixture.report(host, nothing());
        let completion = fixture.completion();
        finished.store(true, std::sync::atomic::Ordering::SeqCst);
        editor.join().unwrap();
        assert_eq!(
            completion,
            Completion {
                reason: EndReason::Finished,
                reclaim: Reclaim::Reclaimed
            }
        );
        fixture.assert_everything_is_removed();
    }
}

#[test]
fn only_a_live_session_with_a_request_can_be_claimed() {
    let fixture = Fixture::new(limits());
    let store = store(&fixture.base);
    assert_eq!(claimable(&store, &fixture.id), Ok(()));
    assert!(claimable(&store, &SessionId::random().unwrap()).is_err());
    // The source was saved again after the build.
    let source = fixture.base.with_file_name("contest").join("A.cpp");
    let text = std::fs::read(&source).unwrap();
    std::fs::write(&source, "\nint main() {}\n").unwrap();
    let message = claimable(&store, &fixture.id).unwrap_err();
    assert!(
        message.contains("A.cpp was changed after it was built"),
        "{message}"
    );
    std::fs::write(&source, text).unwrap();
    let (abandoned, files, lock) = create(&store).unwrap();
    files
        .root
        .publish(
            REQUEST,
            &Request {
                session: abandoned.clone(),
                ..fixture
                    .files
                    .root
                    .read::<Request>(REQUEST)
                    .unwrap()
                    .unwrap()
            },
        )
        .unwrap();
    assert_eq!(claimable(&store, &abandoned), Ok(()));
    drop(lock);
    assert!(claimable(&store, &abandoned).unwrap_err().contains("ended"));
}

#[test]
fn dropping_the_handle_ends_the_session() {
    let fixture = Fixture::new(limits());
    let Fixture {
        _temp,
        base,
        handle,
        ..
    } = fixture;
    drop(handle);
    assert!(store(&base).sessions.names().unwrap().is_empty());
}
