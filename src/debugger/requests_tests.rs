//! Requests for a run through the real files: what a host, a hook, and the editor write, what
//! the owner reads of it, what [`Session`] decides, and the answers that are found afterwards.
//!
//! The owner itself needs the locks and streams of a system, so `owner_tests.rs` plays some of
//! this there. Here it is [`Desk`], which reads, decides, and answers with the same code as the
//! owner; only the streams, the processes, and the clock are made up. The owner looks at its
//! files in one order, but others write them meanwhile, so nothing may depend on that order:
//! these tests try every one.
//!
//! Every number of a file is written out, so that a wrong count cannot hide itself.

use serde_json::json;

use super::*;
use crate::debugger::adapter::Restarts;
use crate::debugger::bridge::{
    AdapterEnd, EditorEvent, EditorNotice, FileReference, Grant, NoticeReader, PROTOCOL,
};
use crate::debugger::output::Outputs;
use crate::debugger::session::{Action, Limits, Settled};
use crate::debugger::store::Store;
use crate::debugger::types::{EditorStart, EndReason, Event, Nonce, Stream};

/// What the owner looks at, one after the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Notices,
    Host,
    Request,
}

use Look::{Host as H, Notices as N, Request as Q};

type Order = [Look; 3];

const ORDERS: [Order; 6] = [
    [N, H, Q],
    [N, Q, H],
    [H, N, Q],
    [H, Q, N],
    [Q, N, H],
    [Q, H, N],
];

/// How `Owner::collect` reads, and the order in which it passes on what it has read.
const READS: Order = [N, H, Q];
const PASSES_ON: Order = [H, N, Q];

/// Takes every order of the reads, and passes on what was read as the owner does and as it was
/// read. The cases have their own files, so they run at the same time.
fn in_every_order(case: impl Fn(Order, Order) + Sync) {
    std::thread::scope(|scope| {
        for reads in ORDERS {
            let case = &case;
            scope.spawn(move || {
                for passes_on in [PASSES_ON, reads] {
                    case(reads, passes_on);
                }
            });
        }
    });
}

const RESTART: EditorEvent = EditorEvent::RestartRequested { restarts: 0 };

struct Desk {
    session: Session,
    requests: Requests,
    notices: NoticeReader,
    /// How many hosts were seen.
    seen: u32,
    outputs: Outputs,
    events: Vec<Event>,
    /// The runs whose program was allowed to run.
    allowed: Vec<u32>,
    asked_to_stop: bool,
    released: bool,
    ended: Option<EndReason>,
    now: Instant,

    // The other side.
    id: SessionId,
    files: SessionDir,
    hosts: u32,
    written: u32,
    _temp: tempfile::TempDir,
}

/// The host of an adapter, and the hook that it starts.
#[derive(Debug, Clone)]
struct Host {
    adapter: AdapterInstanceId,
    nonce: Nonce,
}

impl Host {
    /// One that has written nothing yet.
    fn unseen(number: u32) -> Self {
        Self {
            adapter: AdapterInstanceId(number),
            nonce: Nonce::random().unwrap(),
        }
    }
}

/// The side of the owner.
impl Desk {
    fn new(restarts: Restarts) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_at(temp.path(), &["atc", "debugger"]).unwrap();
        let id = SessionId::random().unwrap();
        let files = SessionDir::create(&store.sessions, &id).unwrap();
        let now = Instant::now();
        let mut desk = Self {
            session: Session::new(id.clone(), Limits::default(), restarts, now),
            requests: Requests::default(),
            notices: NoticeReader::new(),
            seen: 0,
            outputs: Outputs::default(),
            events: Vec::new(),
            allowed: Vec::new(),
            asked_to_stop: false,
            released: false,
            ended: None,
            now,
            id,
            files,
            hosts: 0,
            written: 0,
            _temp: temp,
        };
        desk.handle(vec![Input::Claimed]);
        desk
    }

    fn read(&mut self, what: Look) -> Vec<Input> {
        match what {
            Look::Notices => {
                let notices = self.notices.read(&self.files, self.now).unwrap();
                notices.into_iter().map(Input::Notice).collect()
            }
            Look::Host => {
                let next = AdapterInstanceId(self.seen + 1);
                let started = registration(&self.files, &self.session, next).unwrap();
                self.seen += u32::from(started.is_some());
                let input = started.map(|started| Input::AdapterStarted {
                    adapter: next,
                    nonce: started.nonce,
                    start: started.start,
                });
                input.into_iter().collect()
            }
            Look::Request => {
                let request = self.requests.read(&self.files, &self.session, self.now);
                request.into_iter().collect()
            }
        }
    }

    fn handle(&mut self, inputs: Vec<Input>) {
        for input in inputs {
            for action in self.session.handle(input, self.now) {
                assert_eq!(self.ended, None, "nothing follows the end: {action:?}");
                match action {
                    Action::Prepare(request) => {
                        self.outputs.add(request.generation);
                        let number = RequestNumber(request.generation.0);
                        let grant = grant();
                        self.answer(number, &request, ReadyAnswer::Launch { grant });
                    }
                    Action::Refuse {
                        number,
                        request,
                        message,
                    } => self.answer(number, &request, ReadyAnswer::Refused { message }),
                    Action::Proceed { generation, .. } => self.allowed.push(generation.0),
                    Action::Notify(event) => self.events.push(event),
                    Action::AskEditorToStop => self.asked_to_stop = true,
                    Action::ReleaseOwnership => self.released = true,
                    Action::Finish(end) => self.ended = Some(end.reason),
                    Action::Expire(_) | Action::Deny { .. } => {}
                }
            }
        }
    }

    fn answer(&self, number: RequestNumber, request: &GenerationRequest, answer: ReadyAnswer) {
        // A second answer under the same number is an error here.
        super::answer(&self.files, &self.id, number, request, answer).unwrap();
    }

    /// One look of the owner at its files. `meanwhile` is called before each of the three reads
    /// and after the last one.
    fn look_while(
        &mut self,
        reads: Order,
        passes_on: Order,
        mut meanwhile: impl FnMut(&mut Self, usize),
    ) {
        let mut read = Vec::new();
        for (step, &what) in reads.iter().enumerate() {
            meanwhile(self, step);
            read.push((what, self.read(what)));
        }
        meanwhile(self, reads.len());
        for what in passes_on {
            let index = read.iter().position(|(read, _)| *read == what).unwrap();
            let (_, inputs) = read.swap_remove(index);
            self.handle(inputs);
        }
        self.handle(vec![Input::Tick]);
    }

    fn look(&mut self) {
        self.look_while(READS, PASSES_ON, |_, _| {});
    }

    /// Looks again and again for this long.
    fn wait(&mut self, duration: Duration) {
        let step = (duration / 100).max(Duration::from_millis(20));
        let until = self.now + duration;
        while self.now < until {
            self.now += step.min(until - self.now);
            self.look();
        }
    }

    /// Nothing of this adapter runs any more.
    fn settle(&mut self, host: &Host) {
        self.handle(vec![Input::Settled {
            adapter: host.adapter,
            found: Settled::Gone,
        }]);
    }

    fn finish(&mut self, host: &Host) {
        self.handle(vec![Input::AdapterFinished {
            adapter: host.adapter,
            end: Some(AdapterEnd::Exited { code: 0 }),
        }]);
    }

    fn next(&self) -> Option<u32> {
        self.session.next_request().map(|number| number.0)
    }
}

/// The side of the editor, the hosts, and the hooks.
impl Desk {
    fn host(&mut self) -> Host {
        self.hosts += 1;
        let host = Host::unseen(self.hosts);
        let started = AdapterStarted {
            protocol: PROTOCOL,
            adapter: host.adapter,
            nonce: host.nonce.clone(),
            start: EditorStart(self.hosts),
        };
        let name = numbered(self.hosts, "started");
        self.files.adapters.publish(&name, &started).unwrap();
        host
    }

    /// A host that the owner has seen.
    fn known_host(&mut self) -> Host {
        let host = self.host();
        self.look();
        host
    }

    fn notice(&mut self, start: u32, event: EditorEvent) {
        self.written += 1;
        let notice = EditorNotice {
            start: EditorStart(start),
            certain: false,
            launch_failed: false,
            event,
        };
        let name = format!("{}.json", self.written);
        self.files.status.publish(&name, &notice).unwrap();
    }

    fn content(&self, host: &Host, number: u32) -> GenerationRequest {
        GenerationRequest {
            session: self.id.clone(),
            adapter: host.adapter,
            adapter_nonce: host.nonce.clone(),
            generation: ExecutionGeneration(number),
            nonce: Nonce::random().unwrap(),
        }
    }

    fn put(&self, number: u32, value: &impl serde::Serialize) -> io::Result<()> {
        let name = numbered(number, "request");
        self.files.generations.publish(&name, value)
    }

    /// Takes the first unused number, as `request_generation` of the launch hook does. It has
    /// to be `expected`.
    fn ask(&self, host: &Host, expected: u32) -> GenerationRequest {
        for number in 1..=expected {
            let request = self.content(host, number);
            match self.put(number, &request) {
                Ok(()) => {
                    assert_eq!(number, expected, "the first unused number");
                    return request;
                }
                Err(error) => assert_eq!(error.kind(), io::ErrorKind::AlreadyExists),
            }
        }
        panic!("number {expected} is used already");
    }

    /// What the one who wrote `request` in file `number` finds. The hook takes no answer with
    /// another nonce, number, adapter, or session for its own.
    fn answer_to(&self, number: u32, request: &GenerationRequest) -> Option<ReadyAnswer> {
        let name = numbered(number, "ready");
        let ready = self.files.generations.read::<Ready>(&name).unwrap()?;
        assert_eq!(ready.nonce, request.nonce);
        assert_eq!(ready.generation, ExecutionGeneration(number));
        assert_eq!(ready.adapter, request.adapter);
        assert_eq!(ready.session, self.id);
        Some(ready.answer)
    }

    fn is_answered(&self, number: u32) -> bool {
        let name = numbered(number, "ready");
        self.files.generations.contains(&name).unwrap()
    }

    fn permits(&self, number: u32, request: &GenerationRequest) -> bool {
        let answer = self.answer_to(number, request);
        answer.is_some_and(|answer| answer.permits())
    }

    fn refusal(&self, number: u32, request: &GenerationRequest) -> String {
        match self.answer_to(number, request) {
            Some(ReadyAnswer::Refused { message }) => message,
            other => panic!("{other:?}"),
        }
    }

    /// The program of a request is created, connected, and guarded.
    fn create(&mut self, request: &GenerationRequest) {
        let (generation, nonce) = (request.generation, request.nonce.clone());
        self.handle(vec![
            Input::Launched {
                generation,
                nonce: nonce.clone(),
                pid: 100,
            },
            Input::Guarded { generation, nonce },
            Input::StreamsConnected { generation },
        ]);
    }

    /// From the request to the running program.
    fn run(&mut self, host: &Host, number: u32) -> GenerationRequest {
        let request = self.ask(host, number);
        self.look();
        assert!(self.permits(number, &request));
        self.create(&request);
        assert_eq!(self.allowed.last(), Some(&number));
        request
    }
}

/// The streams belong to the system. Nobody opens these.
fn grant() -> Grant {
    let file = |name: &str| FileReference {
        path: name.into(),
        device: 0,
        inode: 0,
    };
    Grant::Files {
        stdin: file("in"),
        stdout: file("out"),
        stderr: file("err"),
        cwd: "contest".into(),
    }
}

/// Run 1 of adapter 1 runs.
fn running(restarts: Restarts) -> (Desk, Host) {
    let mut desk = Desk::new(restarts);
    let host = desk.known_host();
    desk.run(&host, 1);
    (desk, host)
}

/// A: the Restart is announced and the next adapter is there when the request of the one before
/// it is read.
#[test]
fn a_late_request_of_a_replaced_adapter_takes_nothing_from_the_next_one() {
    in_every_order(|reads, passes_on| {
        // With and without a run before.
        for before in [0, 1] {
            let what = format!("{reads:?} {passes_on:?} {before}");
            let mut desk = Desk::new(Restarts::NewAdapter);
            let mut hosts = vec![desk.known_host()];
            if before == 1 {
                desk.run(&hosts[0], 1);
                desk.notice(1, RESTART);
                hosts.push(desk.known_host());
            }
            let old = hosts.last().unwrap().clone();
            let late = desk.ask(&old, before + 1);
            desk.notice(old.adapter.0, RESTART);
            let new = desk.host();
            let request = desk.ask(&new, before + 2);
            for _ in 0..3 {
                desk.look_while(reads, passes_on, |_, _| {});
            }
            // The old one can have been accepted before the announcement was handled. Its
            // program is not allowed to run all the same.
            assert!(desk.is_answered(before + 1), "{what}");
            assert_eq!(desk.next(), Some(before + 3), "{what}");
            desk.create(&late);
            assert_eq!(desk.allowed.len() as u32, before, "{what}");
            // The new one gets its answer when nothing of the others runs any more.
            for host in &hosts {
                assert_eq!(desk.answer_to(before + 2, &request), None, "{what}");
                desk.settle(host);
            }
            assert!(desk.permits(before + 2, &request), "{what}");
            desk.create(&request);
            assert_eq!(desk.allowed.last(), Some(&(before + 2)), "{what}");
            desk.now += Duration::from_secs(30);
            desk.look();
            assert!(!desk.asked_to_stop, "{what}");
        }
    });
}

/// In the order of the owner, the late request is refused, and that is its only effect.
#[test]
fn a_late_request_of_a_replaced_adapter_does_not_move_the_deadline_of_the_restart() {
    let (mut desk, first) = running(Restarts::NewAdapter);
    desk.notice(1, RESTART);
    let second = desk.known_host();
    let late = desk.ask(&second, 2);
    desk.notice(2, RESTART);
    desk.host();
    desk.look();
    assert_eq!(desk.refusal(2, &late), "the program is restarted");
    assert_eq!(desk.next(), Some(3));
    // The third adapter does not ask, so the Restart is not confirmed.
    for host in [&first, &second] {
        desk.settle(host);
    }
    desk.wait(Duration::from_millis(19_999));
    assert!(!desk.asked_to_stop);
    desk.wait(Duration::from_millis(1));
    assert!(desk.asked_to_stop);
}

/// B and C: the announcement of a Restart, the host of the next adapter, and its request are
/// written one after the other, at any time while the owner looks. The result is the same.
#[test]
fn a_restart_does_not_depend_on_when_the_owner_looks() {
    // Before each read of a look, after the last one, and before the next look.
    const POINTS: usize = 5;
    in_every_order(|reads, passes_on| {
        for announced in 0..POINTS {
            for started in announced..POINTS {
                for asked in started..POINTS {
                    let what = format!("{reads:?} {passes_on:?} {announced} {started} {asked}");
                    let (mut desk, first) = running(Restarts::NewAdapter);
                    let mut host = None;
                    let mut request = None;
                    for look in 0..4 {
                        desk.look_while(reads, passes_on, |desk, step| {
                            let point = look * 4 + step;
                            if point == announced {
                                desk.notice(1, RESTART);
                            }
                            if point == started {
                                host = Some(desk.host());
                            }
                            if point == asked {
                                request = Some(desk.ask(host.as_ref().unwrap(), 2));
                            }
                        });
                    }
                    let request = request.unwrap();
                    // Accepted, and waiting for the adapter before it.
                    assert_eq!(desk.next(), Some(3), "{what}");
                    assert_eq!(desk.answer_to(2, &request), None, "{what}");
                    desk.settle(&first);
                    assert!(desk.permits(2, &request), "{what}");
                    desk.create(&request);
                    assert_eq!(desk.allowed, [1, 2], "{what}");
                    assert!(!desk.asked_to_stop, "{what}");
                }
            }
        }
    });
}

/// The owner stands still while the user restarts twice. Whatever it has read by then, the third
/// adapter gets the run of its own request, and the second one none.
#[test]
fn two_restarts_do_not_depend_on_when_the_owner_looks() {
    in_every_order(|reads, passes_on| {
        // The first `split` things are written before one read, the others before the next one.
        for split in 0..=6 {
            for point in 0..4 {
                let what = format!("{reads:?} {passes_on:?} {split} {point}");
                let (mut desk, first) = running(Restarts::NewAdapter);
                let mut hosts = Vec::new();
                let mut requests = Vec::new();
                for look in 0..6 {
                    desk.look_while(reads, passes_on, |desk, step| {
                        let things = match look * 4 + step {
                            at if at == point => 0..split,
                            at if at == point + 1 => split..6,
                            _ => return,
                        };
                        for thing in things {
                            match thing {
                                0 => desk.notice(1, RESTART),
                                3 => desk.notice(2, RESTART),
                                1 | 4 => hosts.push(desk.host()),
                                _ => {
                                    let number = requests.len() as u32 + 2;
                                    requests.push(desk.ask(hosts.last().unwrap(), number));
                                }
                            }
                        }
                    });
                }
                assert_eq!(desk.next(), Some(4), "{what}");
                for host in [&first, &hosts[0]] {
                    assert!(!desk.is_answered(3), "{what}");
                    desk.settle(host);
                }
                assert!(!desk.permits(2, &requests[0]), "{what}");
                assert!(desk.permits(3, &requests[1]), "{what}");
                desk.create(&requests[1]);
                assert_eq!(desk.allowed, [1, 3], "{what}");
                assert!(!desk.asked_to_stop, "{what}");
            }
        }
    });
}

/// B: the same for the first adapter of a session, of both kinds.
#[test]
fn a_first_request_does_not_depend_on_when_the_owner_looks() {
    in_every_order(|reads, passes_on| {
        for restarts in [Restarts::WithinAdapter, Restarts::NewAdapter] {
            for started in 0..4 {
                for asked in started..4 {
                    let what = format!("{reads:?} {passes_on:?} {started} {asked}");
                    let mut desk = Desk::new(restarts);
                    let mut host = None;
                    let mut request = None;
                    for look in 0..2 {
                        desk.look_while(reads, passes_on, |desk, step| {
                            if (look, step) == (0, started) {
                                host = Some(desk.host());
                            }
                            if (look, step) == (0, asked) {
                                request = Some(desk.ask(host.as_ref().unwrap(), 1));
                            }
                        });
                    }
                    let request = request.unwrap();
                    assert!(desk.permits(1, &request), "{what}");
                    assert_eq!(desk.next(), Some(2), "{what}");
                    desk.create(&request);
                    assert_eq!(desk.allowed, [1], "{what}");
                    desk.now += Duration::from_secs(70);
                    desk.look();
                    assert!(!desk.asked_to_stop, "{what}");
                }
            }
        }
    });
}

/// What can be in file 2 that is no request of `host`, and what is said about it.
fn unusable(desk: &Desk, host: &Host) -> Vec<(serde_json::Value, &'static str)> {
    let valid = serde_json::to_value(desk.content(host, 2)).unwrap();
    let with = |key: &str, value: serde_json::Value| {
        let mut other = valid.clone();
        other[key] = value;
        other
    };
    let random = || json!(Nonce::random().unwrap());
    vec![
        // D
        (with("adapterNonce", random()), "key of its debug adapter"),
        // E
        (with("generation", json!(9)), "another run than its file"),
        (with("generation", json!(1)), "another run than its file"),
        (with("session", random()), "another debug session"),
        (with("nonce", json!("short")), "cannot be read"),
        (with("generation", json!(-1)), "cannot be read"),
        (json!({}), "cannot be read"),
        (json!("x".repeat(70_000)), "cannot be read"),
    ]
}

/// D and E, where the editor replaces the adapters: such a request is refused, its number is
/// used up, and the session goes on.
#[test]
fn a_request_that_cannot_be_right_stops_no_session_whose_adapters_are_replaced() {
    for index in 0.. {
        let (mut desk, first) = running(Restarts::NewAdapter);
        desk.notice(1, RESTART);
        let second = desk.known_host();
        let Some((value, expected)) = unusable(&desk, &second).into_iter().nth(index) else {
            break;
        };
        desk.put(2, &value).unwrap();
        desk.look();
        match serde_json::from_value::<GenerationRequest>(value) {
            Ok(request) => {
                let message = desk.refusal(2, &request);
                assert!(message.contains(expected), "{message}");
            }
            // Nothing tells whom to answer.
            Err(_) => assert!(!desk.is_answered(2)),
        }
        assert!(!desk.is_answered(9), "the number is that of the file");
        assert_eq!(desk.next(), Some(3));
        assert!(!desk.asked_to_stop, "{expected}");
        // The adapter itself asks in the next file and gets that run.
        let request = desk.ask(&second, 3);
        desk.look();
        desk.settle(&first);
        assert!(desk.permits(3, &request), "{expected}");
        desk.create(&request);
        assert_eq!(desk.allowed, [1, 3]);
    }
}

/// D and E, where the adapter handles Restart itself: the runs could not be told apart any
/// more, so the session says why and ends, in the same way as for any other reason.
#[test]
fn a_request_that_cannot_be_right_ends_a_session_whose_adapter_restarts_itself() {
    for index in 0.. {
        let (mut desk, host) = running(Restarts::WithinAdapter);
        let mut values = unusable(&desk, &host);
        // There is no other adapter that could come from a Restart.
        let mut other = serde_json::to_value(desk.content(&host, 2)).unwrap();
        other["adapter"] = json!(2);
        values.push((other, "not come from the current debug adapter"));
        let Some((value, expected)) = values.into_iter().nth(index) else {
            break;
        };
        desk.put(2, &value).unwrap();
        desk.look();
        assert!(desk.asked_to_stop, "{expected}");
        if let Ok(request) = serde_json::from_value::<GenerationRequest>(value) {
            assert!(desk.refusal(2, &request).contains(expected));
        }
        // A request that comes meanwhile is answered, but gets nothing.
        let request = desk.ask(&host, 3);
        desk.look();
        assert_eq!(desk.refusal(3, &request), "the debug session is ending");
        // The adapter is ended without the editor if need be, and its end is waited for.
        assert!(!desk.released && desk.ended.is_none());
        desk.wait(Duration::from_secs(5));
        assert!(desk.released && desk.ended.is_none());
        desk.finish(&host);
        match &desk.ended {
            Some(EndReason::Failed(message)) => {
                assert!(message.contains("request 2"), "{message}");
                assert!(message.contains(expected), "{message}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(desk.allowed, [1]);
    }
}

/// The normal Restart of `lldb-dap`: every request gets the run with the number of its file, and
/// an exit code belongs to the run that the editor counted.
#[test]
fn an_adapter_that_restarts_itself_gets_run_after_run() {
    let (mut desk, host) = running(Restarts::WithinAdapter);
    for number in 2..=5 {
        let restart = EditorEvent::RestartRequested {
            restarts: number - 1,
        };
        // The hook can be faster than the notice.
        if number % 2 == 0 {
            desk.notice(1, restart.clone());
            desk.look();
        }
        desk.run(&host, number);
        desk.notice(1, restart);
        for restarts in 0..number {
            let event = EditorEvent::Exited {
                restarts,
                exit_code: i64::from(restarts) + 10,
            };
            desk.notice(1, event);
        }
        desk.events.clear();
        desk.look();
        assert_eq!(
            desk.events,
            [Event::Exited {
                generation: ExecutionGeneration(number),
                exit_code: i64::from(number) + 9,
            }]
        );
    }
    desk.wait(Duration::from_secs(30));
    assert!(!desk.asked_to_stop);
    assert_eq!(desk.allowed, [1, 2, 3, 4, 5]);
    desk.notice(1, EditorEvent::Disconnecting);
    desk.look();
    desk.finish(&host);
    assert_eq!(desk.ended, Some(EndReason::Finished));
}

/// Request 2 gets no run. Exit codes, output, and the wait for the old adapters belong to runs 1
/// and 3, and to nothing in between.
#[test]
fn a_run_that_does_not_exist_gets_nothing_that_belongs_to_another_one() {
    let (mut desk, first) = running(Restarts::NewAdapter);
    let output = |desk: &Desk, number| {
        let output = desk.outputs.get(ExecutionGeneration(number))?;
        Some(output.stream(Stream::Stdout).read_from(0, 100).bytes)
    };
    let write = |desk: &Desk, number, text: &str| {
        let output = desk.outputs.get(ExecutionGeneration(number)).unwrap();
        output.stream(Stream::Stdout).append(text.as_bytes());
    };
    write(&desk, 1, "one");
    desk.notice(1, RESTART);
    let second = desk.known_host();
    desk.notice(2, RESTART);
    let refused = desk.ask(&second, 2);
    desk.look();
    assert_eq!(desk.refusal(2, &refused), "the program is restarted");
    let third = desk.known_host();
    let request = desk.ask(&third, 3);
    desk.look();

    // Both adapters before it have to be gone, also the one that got no run.
    assert_eq!(
        desk.session.settling(),
        [AdapterInstanceId(1), AdapterInstanceId(2)]
    );
    desk.settle(&first);
    assert_eq!(desk.answer_to(3, &request), None);
    // Whatever the hook of the refused request does, it starts nothing.
    desk.create(&refused);
    assert_eq!(desk.allowed, [1]);
    desk.settle(&second);
    assert!(desk.permits(3, &request));
    desk.create(&request);
    assert_eq!(desk.allowed, [1, 3]);

    write(&desk, 1, " late");
    write(&desk, 3, "three");
    assert_eq!(output(&desk, 1).unwrap(), b"one late");
    assert_eq!(output(&desk, 2), None);
    assert_eq!(output(&desk, 3).unwrap(), b"three");

    desk.events.clear();
    for (start, restarts, exit_code) in [
        (1, 0, 7),
        (2, 0, 8),
        (3, 0, 9),
        // As if an adapter had restarted itself into the gap, or out of it.
        (1, 1, 1),
        (1, 2, 1),
        (2, 1, 1),
    ] {
        let event = EditorEvent::Exited {
            restarts,
            exit_code,
        };
        desk.notice(start, event);
    }
    desk.look();
    assert_eq!(
        desk.events,
        [Event::Exited {
            generation: ExecutionGeneration(3),
            exit_code: 9
        }]
    );
    desk.notice(3, EditorEvent::Disconnecting);
    desk.look();
    desk.finish(&third);
    assert_eq!(desk.ended, Some(EndReason::Finished));
}

/// A request whose host is never seen is refused after 3 s. Until then, the files after it are
/// not read; afterwards they are, in their order.
#[test]
fn a_request_that_nothing_explains_is_refused_after_a_while() {
    let (mut desk, first) = running(Restarts::NewAdapter);
    desk.notice(1, RESTART);
    let lost = desk.ask(&Host::unseen(7), 2);
    desk.look();
    let second = desk.known_host();
    let request = desk.ask(&second, 3);
    desk.settle(&first);
    desk.wait(Duration::from_millis(2999));
    assert_eq!(desk.next(), None);
    assert!(!desk.is_answered(2) && !desk.is_answered(3));
    desk.wait(Duration::from_millis(1));
    let message = desk.refusal(2, &lost);
    assert!(message.contains("did not register in time"), "{message}");
    assert_eq!(desk.next(), Some(3));
    desk.look();
    assert!(desk.permits(3, &request));
    desk.create(&request);
    desk.wait(Duration::from_secs(30));
    assert!(!desk.asked_to_stop);
    assert_eq!(desk.allowed, [1, 3]);

    // Where the adapter restarts itself, the session ends.
    let mut desk = Desk::new(Restarts::WithinAdapter);
    let lost = desk.ask(&Host::unseen(1), 1);
    desk.look();
    desk.wait(Duration::from_secs(3));
    let message = desk.refusal(1, &lost);
    assert!(message.contains("did not register in time"), "{message}");
    assert!(matches!(
        &desk.ended,
        Some(EndReason::Failed(reason)) if reason.contains(&message)
    ));
}

/// The owner is told to end while a request waits: for its host, for the announcement of its
/// Restart, or, accepted already, for the adapter before it.
#[test]
fn an_end_answers_the_request_that_waits() {
    for what in ["host", "announcement", "adapter"] {
        for force in [false, true] {
            let (mut desk, first) = running(Restarts::NewAdapter);
            let host = match what {
                "host" => Host::unseen(2),
                _ => desk.known_host(),
            };
            if what == "adapter" {
                desk.notice(1, RESTART);
            }
            let request = desk.ask(&host, 2);
            desk.look();
            assert!(!desk.is_answered(2), "{what}");
            desk.handle(vec![Input::End { force }]);
            let message = desk.refusal(2, &request);
            assert_eq!(message, EndReason::Requested.to_string(), "{what}");
            // Whatever comes now, nothing starts, and nothing is answered twice.
            desk.notice(1, RESTART);
            desk.settle(&first);
            desk.wait(Duration::from_millis(100));
            assert_eq!(desk.next(), Some(3), "{what}");
            let more = desk.ask(&host, 3);
            desk.look();
            assert_eq!(desk.refusal(3, &more), "the debug session is ending");
            desk.finish(if what == "adapter" { &host } else { &first });
            assert_eq!(desk.ended, Some(EndReason::Requested), "{what}");
            assert_eq!(desk.allowed, [1]);
        }
    }
}

/// The same file comes again, as it would if it was read once more before it was handled.
#[test]
fn a_request_that_is_read_twice_is_decided_once() {
    let (mut desk, first) = running(Restarts::NewAdapter);
    desk.notice(1, RESTART);
    let second = desk.known_host();
    let mut foreign = desk.content(&second, 2);
    foreign.adapter_nonce = Nonce::random().unwrap();
    desk.put(2, &foreign).unwrap();
    for (number, next) in [(2, 3), (3, 4)] {
        if number == 3 {
            desk.ask(&second, 3);
        }
        let inputs = [desk.read(Q), desk.read(Q), desk.read(Q)].concat();
        assert_eq!(inputs.len(), 3);
        desk.handle(inputs);
        assert_eq!(desk.next(), Some(next));
    }
    desk.settle(&first);
    assert!(desk.is_answered(3) && !desk.is_answered(4));

    // While it waits, it is not read again at all.
    let (mut desk, _first) = running(Restarts::NewAdapter);
    let second = desk.known_host();
    desk.ask(&second, 2);
    let again = desk.read(Q);
    desk.look();
    assert!(desk.read(Q).is_empty());
    desk.handle(again);
    assert_eq!(desk.next(), None);
    desk.notice(1, RESTART);
    desk.look();
    assert_eq!(desk.next(), Some(3));
}

/// A request that cannot be read for a moment is neither lost nor taken for a wrong one, also
/// where a wrong one ends the session.
#[test]
fn a_request_that_cannot_be_read_for_a_moment_is_not_lost() {
    const NAME: &str = "1.request.json";
    // A directory has the name, so that every system fails to read it.
    let block = |desk: &Desk| drop(desk.files.generations.create_child(NAME).unwrap());
    let unblock = |desk: &Desk| desk.files.generations.remove_child(NAME).unwrap();

    for restarts in [Restarts::WithinAdapter, Restarts::NewAdapter] {
        let start = || {
            let mut desk = Desk::new(restarts);
            let host = desk.known_host();
            block(&desk);
            desk.look();
            (desk, host)
        };
        let (mut desk, host) = start();
        desk.wait(Duration::from_millis(2999));
        assert!(!desk.asked_to_stop && desk.ended.is_none());
        assert_eq!(desk.next(), Some(1), "the same file is read again");
        unblock(&desk);
        desk.run(&host, 1);
        assert_eq!(desk.allowed, [1]);

        // If it lasts, the session ends, and says why.
        let (mut desk, host) = start();
        desk.wait(Duration::from_secs(3));
        assert!(desk.asked_to_stop);
        desk.finish(&host);
        assert!(matches!(
            &desk.ended,
            Some(EndReason::Failed(message)) if message.contains("cannot be used")
        ));

        // Two short ones are not a long one.
        let (mut desk, host) = start();
        desk.wait(Duration::from_secs(2));
        unblock(&desk);
        desk.wait(Duration::from_secs(10));
        block(&desk);
        desk.wait(Duration::from_secs(2));
        unblock(&desk);
        desk.run(&host, 1);
        assert!(!desk.asked_to_stop);
    }
}

/// What happens on Windows: another program, such as a virus scanner, has the file open and
/// shares it with nobody.
#[cfg(windows)]
#[test]
fn a_request_that_another_program_holds_is_read_later() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let mut desk = Desk::new(Restarts::WithinAdapter);
    let host = desk.known_host();
    let request = desk.ask(&host, 1);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(desk.files.generations.file("1.request.json"))
        .unwrap();
    desk.look();
    desk.wait(Duration::from_secs(1));
    assert!(!desk.is_answered(1));
    assert!(!desk.asked_to_stop && desk.ended.is_none());
    drop(held);
    desk.look();
    assert!(desk.permits(1, &request));
}
