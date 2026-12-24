//! Every state against everything that can happen in it, with a stand-in for the debugger and a
//! time that the tests move. No thread, no file, and no waiting.

use super::stand_in::{StandIn, StandInSession, path, target, task_id};
use super::*;
use crate::debugger::ExecutionGeneration;
use crate::tui::message::RunGeneration;
use std::rc::Rc;

mod runs;
mod stops;

const CONTEST: &str = "abc123";
const OTHER: &str = "abc124";

struct Bench {
    world: Rc<StandIn>,
    hub: DebugHub,
    now: Instant,
    contest: RunGeneration,
    other: RunGeneration,
}

/// What a test finds in the source after a save, compared with what A was built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Same,
    Changed,
    Missing,
    Unreadable,
}

impl Found {
    const ALL: [Self; 4] = [Self::Same, Self::Changed, Self::Missing, Self::Unreadable];

    /// How `describe` tells it.
    fn mark(self) -> &'static str {
        match self {
            Self::Same => "",
            Self::Changed | Self::Missing => "!",
            Self::Unreadable => "?",
        }
    }
}

impl Bench {
    /// Nothing is debugged, and every source has the content `1`.
    fn new() -> Self {
        let (world, hub) = StandIn::new();
        let [contest, other] = [CONTEST, OTHER].map(RunGeneration::new);
        hub.generations.registered(contest.scope());
        hub.generations.registered(other.scope());
        for contest in [CONTEST, OTHER] {
            for source in ["A", "B", "C"] {
                world.write(path(contest, &format!("{source}.cpp")), "1");
            }
        }
        Self {
            world,
            hub,
            now: Instant::now(),
            contest,
            other,
        }
    }

    /// The program of A ended, and its result is there.
    fn result() -> Self {
        let mut bench = Self::running();
        bench.last().complete(EndKind::Finished);
        bench.settle();
        assert_eq!(bench.state(), "result A.cpp#1: Finished");
        bench
    }

    /// A is to be debugged. Nobody knows yet from what it is built.
    fn building() -> Self {
        let mut bench = Self::new();
        bench.start("A1");
        bench.last().add(Event::Preparing(PrepareStep::Building));
        bench.settle();
        assert_eq!(bench.state(), "running A.cpp#1");
        bench
    }

    /// A is debugged. It was built from `1`.
    fn running() -> Self {
        let mut bench = Self::building();
        bench.last().publish("1");
        bench.settle();
        assert_eq!(bench.state(), "running A.cpp#1");
        assert!(bench.hub.check.is_none());
        bench
    }

    /// The program of A ended by itself, and what is left of it is still looked at.
    fn reclaiming() -> Self {
        let mut bench = Self::running();
        bench.last().reclaim();
        bench.poll();
        assert_eq!(bench.state(), "reclaiming A.cpp#1");
        bench
    }

    /// A ends for B.
    fn ending() -> Self {
        let mut bench = Self::running();
        bench.start("B1");
        assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");
        bench
    }

    /// `A1` is the source `A.cpp` with the input of sample 1.
    fn target(&self, name: &str) -> Target {
        Self::target_in(&self.contest, name)
    }

    fn target_in(generation: &RunGeneration, name: &str) -> Target {
        let (problem, sample) = name.split_at(1);
        let source = format!("{problem}.cpp");
        target(
            generation.scope(),
            problem,
            &source,
            sample.parse().unwrap(),
        )
    }

    #[track_caller]
    fn start(&mut self, name: &str) {
        let target = self.target(name);
        assert_eq!(self.hub.start(target), Ok(()));
        self.poll();
    }

    fn write(&self, problem: &str, content: &str) {
        self.world
            .write(path(CONTEST, &format!("{problem}.cpp")), content);
    }

    /// The watcher notices a save, maybe a late one, and the hub hears of it.
    #[track_caller]
    fn saved(&mut self, problem: &str) {
        self.mark(CONTEST, &format!("{problem}.cpp"));
        self.poll();
    }

    /// The watcher notices a save.
    fn mark(&self, contest: &str, source: &str) {
        let name = SourceName::fixture(&["A", "B", "C"], source);
        self.hub.debugged_source().changed(contest, &name);
    }

    fn finds(&self, problem: &str, found: Found) {
        let content = match found {
            Found::Same => SourceContent::Sha256("1".into()),
            Found::Changed => SourceContent::Sha256("2".into()),
            Found::Missing => SourceContent::Missing,
            Found::Unreadable => SourceContent::Unreadable("denied".into()),
        };
        let source = path(CONTEST, &format!("{problem}.cpp"));
        self.world.set(source, content);
    }

    /// The session `index` ends because atc asked for it.
    #[track_caller]
    fn completed(&mut self, index: usize) {
        let session = self.world.session(index);
        assert_eq!(session.ends.get(), 1);
        session.complete(EndKind::EndedByCaller);
        self.poll();
    }

    /// Everything that the hub keeps to at every moment is checked here.
    #[track_caller]
    fn poll(&mut self) {
        self.hub.poll(self.now);
        let hub = &mut self.hub;
        if hub.next.is_some() {
            // It waits for the end of a session and for nothing else.
            let ending = hub.session.as_ref().and_then(|it| it.ending.as_ref());
            assert!(ending.is_some_and(|ending| ending.asked));
        }
        if hub.compared().is_none() {
            assert!(hub.check.is_none());
        }
        if let Some(subject) = hub.current().filter(|it| it.source != SourceState::Current) {
            assert!(!matches!(subject.state, CurrentState::Next));
        }
    }

    #[track_caller]
    fn pass(&mut self, time: Duration) {
        self.now += time;
        self.poll();
    }

    /// Long enough for any look at a source that can be read.
    #[track_caller]
    fn settle(&mut self) {
        for _ in 0..3 {
            self.pass(SETTLE_GAP);
        }
    }

    fn state(&self) -> String {
        self.hub.describe().replace("abc123/", "")
    }

    fn last(&self) -> Rc<StandInSession> {
        self.world.last()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        self.world.finish();
    }
}

type Column = (&'static str, fn() -> Bench);

/// "reclaiming" is a session that runs no more, although atc did not ask for its end.
const COLUMNS: [Column; 6] = [
    ("nothing", Bench::new),
    ("result", Bench::result),
    ("building", Bench::building),
    ("running", Bench::running),
    ("reclaiming", Bench::reclaiming),
    ("ending", Bench::ending),
];

/// Runs `event` in every state, and compares what follows with `expected`.
#[track_caller]
fn row(event: impl Fn(&mut Bench), expected: [&str; 6]) -> [Bench; 6] {
    let mut expected = expected.into_iter();
    COLUMNS.map(|(name, column)| {
        let mut bench = column();
        event(&mut bench);
        assert_eq!(bench.state(), expected.next().unwrap(), "from {name}");
        bench
    })
}

fn requested(bench: &Bench, index: usize) -> (String, usize) {
    let request = &bench.world.session(index).request;
    (
        request.target.source.file_name().to_owned(),
        request.sample.get(),
    )
}

#[test]
fn another_target_replaces_what_is_debugged_and_what_waits() {
    for (another, state) in [("C1", "C.cpp#1"), ("A2", "A.cpp#2")] {
        let running = format!("running {state}");
        let ending = format!("ending A.cpp#1 then {state}");
        let benches = row(
            |bench| bench.start(another),
            [&running, &running, &ending, &ending, &ending, &ending],
        );
        for (mut bench, (name, _)) in benches.into_iter().zip(COLUMNS) {
            bench.settle();
            if !matches!(name, "nothing" | "result") {
                assert_eq!(bench.state(), ending, "{name}");
                bench.completed(0);
            }
            assert_eq!(bench.state(), running, "{name}");
            // B was never started.
            let started = if name == "nothing" { 1 } else { 2 };
            assert_eq!(bench.world.started(), started, "{name}");
            assert_eq!(bench.last().ends.get(), 0);
            let (source, sample) = requested(&bench, started - 1);
            assert_eq!(format!("{source}#{sample}"), state);
        }
    }
}

/// Also when its source is what it was. What is told about the source goes with what it was told of.
#[test]
fn the_same_target_always_starts_anew() {
    for found in Found::ALL {
        let ending = &format!("ending A.cpp#1{} then A.cpp#1", found.mark());
        let benches = row(
            |bench| {
                bench.finds("A", found);
                bench.saved("A");
                bench.settle();
                bench.start("A1");
            },
            [
                "running A.cpp#1",
                "running A.cpp#1",
                "ending A.cpp#1 then A.cpp#1",
                ending,
                ending,
                "ending A.cpp#1 then A.cpp#1",
            ],
        );
        for (mut bench, (name, _)) in benches.into_iter().zip(COLUMNS).skip(2) {
            bench.settle();
            assert_eq!(bench.world.started(), 1, "{name}");
            bench.completed(0);
            assert_eq!(bench.state(), "running A.cpp#1", "{found:?}");
            assert_eq!(bench.world.started(), 2);
            assert_eq!(bench.last().ends.get(), 0);
        }
    }
    // The same as the next one.
    let mut bench = Bench::ending();
    bench.start("B1");
    assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "running B.cpp#1");
    assert_eq!(bench.world.started(), 2);
}

#[test]
fn a_target_of_an_ended_generation_is_refused_and_changes_nothing() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        let state = bench.state();
        bench.hub.generations.retired(bench.other.scope());
        for source in ["A1", "B1", "C1"] {
            let target = Bench::target_in(&bench.other, source);
            assert_eq!(bench.hub.start(target), Err(GenerationEnded), "{name}");
        }
        bench.poll();
        assert_eq!(bench.state(), state);

        // The refusal comes before the hub notices the end by itself.
        bench.hub.generations.retired(bench.contest.scope());
        let refused = bench.hub.start(bench.target("A1"));
        assert_eq!(refused, Err(GenerationEnded), "{name}");
        assert_eq!(bench.state(), state);
    }
}

/// Whatever is with the source: that is how the debugging ends when its source is gone, and with it
/// the selection.
#[test]
fn dismissing_ends_everything_but_the_warnings() {
    for found in Found::ALL {
        let ending = &format!("ending A.cpp#1{}", found.mark());
        let benches = row(
            |bench| {
                bench.hub.warnings.push(ReclaimWarning {
                    directory: Some("left".into()),
                    detail: "left".into(),
                });
                for problem in ["A", "B"] {
                    bench.finds(problem, found);
                    bench.saved(problem);
                }
                bench.settle();
                bench.hub.dismiss();
                bench.poll();
            },
            [
                "nothing",
                "nothing",
                "ending A.cpp#1",
                ending,
                ending,
                "ending A.cpp#1",
            ],
        );
        for (mut bench, (name, _)) in benches.into_iter().zip(COLUMNS) {
            if bench.hub.is_active() {
                bench.completed(0);
            }
            bench.settle();
            assert_eq!(bench.state(), "nothing", "{name}");
            assert_eq!(bench.hub.warning_count(), 1);
            assert!(bench.world.started() <= 1);
        }
    }
}

#[test]
fn only_a_save_of_the_compared_source_is_looked_at() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        let state = bench.state();
        let compared = matches!(name, "result" | "running" | "reclaiming");
        for source in ["A.cpp", "B.cpp", "C.cpp"] {
            bench.mark(OTHER, source);
            if !(compared && source == "A.cpp") {
                bench.mark(CONTEST, source);
            }
        }
        bench.mark(CONTEST, "A.2.cpp");
        let reads = bench.world.reads.get();
        bench.poll();
        assert_eq!(bench.world.reads.get(), reads, "{name}");
        bench.saved("A");
        let reads = bench.world.reads.get() - reads;
        assert_eq!(reads, usize::from(compared), "{name}");
        assert_eq!(bench.state(), state);
    }
}

#[test]
fn a_save_ends_nothing_and_only_the_content_decides_what_is_told() {
    for found in Found::ALL {
        let mark = found.mark();
        let benches = row(
            |bench| {
                for problem in ["A", "B"] {
                    bench.finds(problem, found);
                    bench.saved(problem);
                }
                bench.settle();
            },
            [
                "nothing",
                &format!("result A.cpp#1{mark}: Finished"),
                "running A.cpp#1",
                &format!("running A.cpp#1{mark}"),
                &format!("reclaiming A.cpp#1{mark}"),
                "ending A.cpp#1 then B.cpp#1",
            ],
        );
        for (mut bench, (name, column)) in benches.into_iter().zip(COLUMNS) {
            // The next save is told from its content again, and the first one is forgotten.
            for next in Found::ALL.into_iter().chain([Found::Same]) {
                bench.finds("A", next);
                bench.saved("A");
                bench.settle();
                let mark = if matches!(name, "result" | "running" | "reclaiming") {
                    next.mark()
                } else {
                    ""
                };
                let state = bench.state();
                assert_eq!(state.contains(['!', '?']), !mark.is_empty(), "{name}");
                assert!(state.contains(&format!("A.cpp#1{mark}")) || name == "nothing");
            }
            assert_eq!(bench.state(), column().state());
            if name != "nothing" {
                let ends = usize::from(name == "ending");
                assert_eq!(bench.world.session(0).ends.get(), ends);
                assert_eq!(bench.world.started(), 1);
            }
        }
    }
}

#[test]
fn a_generation_that_ends_takes_its_debugging_with_it_and_leaves_the_reason() {
    for found in Found::ALL {
        let ending = &format!("ending A.cpp#1{}", found.mark());
        let benches = row(
            |bench| {
                bench.finds("A", found);
                bench.saved("A");
                bench.settle();
                bench.hub.generations.retired(bench.contest.scope());
                bench.poll();
            },
            [
                "nothing",
                "result A.cpp#1: generation ended",
                "ending A.cpp#1",
                ending,
                ending,
                "ending A.cpp#1",
            ],
        );
        for (mut bench, (name, _)) in benches.into_iter().zip(COLUMNS).skip(1) {
            if name != "result" {
                bench.completed(0);
            }
            // Its source is compared with nothing any more.
            let left = if name == "ending" { "B" } else { "A" };
            let state = format!("result {left}.cpp#1: generation ended");
            for _ in 0..2 {
                assert_eq!(bench.state(), state, "{name}");
                bench.saved(left);
                bench.settle();
            }
            bench.hub.dismiss();
            bench.poll();
            assert_eq!(bench.state(), "nothing");
        }
    }

    // Only that of the next target: the session ends for it already.
    let mut bench = Bench::running();
    let target = Bench::target_in(&bench.other, "A1");
    bench.hub.start(target).unwrap();
    bench.hub.generations.retired(bench.other.scope());
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "result abc124/A.cpp#1: generation ended");

    // Only that of the session, which ends already: the next one stays.
    let mut bench = Bench::running();
    let target = Bench::target_in(&bench.other, "A1");
    bench.hub.start(target).unwrap();
    bench.hub.generations.retired(bench.contest.scope());
    bench.poll();
    bench.completed(0);
    assert_eq!(bench.state(), "running abc124/A.cpp#1");

    // A reason goes away like any result, and does not stay for the next generation.
    let mut bench = Bench::result();
    bench.hub.generations.retired(bench.contest.scope());
    bench.poll();
    let next = RunGeneration::new(CONTEST);
    bench.hub.generations.registered(next.scope());
    bench.poll();
    let ended = bench.hub.target().unwrap().clone();
    assert_eq!(bench.hub.start(ended), Err(GenerationEnded));
    // The view makes the target anew, in its own generation.
    bench.contest = next;
    bench.start("A1");
    assert_eq!(bench.state(), "running A.cpp#1");
}

fn unconfirmed(directory: Option<&str>) -> Reclaim {
    Reclaim::Unconfirmed {
        directory: directory.map(PathBuf::from),
        detail: "still there".into(),
    }
}

/// Every end, whatever is left, for every reason that atc had to end it.
#[test]
fn an_end_leaves_a_result_only_if_atc_did_not_want_it() {
    type Before = fn(&mut Bench);
    let reasons: [(&str, Before, Option<&str>); 8] = [
        ("nobody", |_| {}, None),
        (
            "save",
            |it| {
                it.write("A", "2");
                it.saved("A");
                it.settle();
            },
            None,
        ),
        ("dismissed", |it| it.hub.dismiss(), Some("nothing")),
        ("home", |it| it.hub.leave_all(), Some("nothing")),
        (
            "refresh",
            |it| it.hub.leave_contest(CONTEST),
            Some("nothing"),
        ),
        ("exit", |it| it.hub.request_exit(), Some("nothing")),
        ("another", |it| it.start("B1"), Some("running B.cpp#1")),
        (
            "generation",
            |it| {
                it.hub.generations.retired(it.contest.scope());
                it.poll();
            },
            Some("result A.cpp#1: generation ended"),
        ),
    ];
    let kinds = [
        (EndKind::Finished, Some("Finished")),
        (
            EndKind::RuntimeError { exit_code: 3 },
            Some("RuntimeError { exit_code: 3 }"),
        ),
        (EndKind::StartFailed, Some("StartFailed")),
        (EndKind::Unidentified, Some("Unidentified")),
        (EndKind::StoppedInEditor, None),
    ];
    let reclaims = [
        Reclaim::Reclaimed,
        Reclaim::ReclaimedWithWarning {
            zombies: 1,
            files: None,
        },
        Reclaim::NotStarted { files: None },
        unconfirmed(Some("left")),
        unconfirmed(None),
    ];
    // The reason comes while the program runs, or after the end was decided without it.
    let columns: [fn() -> Bench; 2] = [Bench::running, Bench::reclaiming];
    for (column, (reason, before, left)) in columns
        .into_iter()
        .flat_map(|column| reasons.map(|reason| (column, reason)))
    {
        for (kind, own) in kinds {
            for reclaim in &reclaims {
                let mut bench = column();
                before(&mut bench);
                bench.world.session(0).complete_with(kind, reclaim.clone());
                bench.poll();
                let mark = if reason == "save" { "!" } else { "" };
                let own = own.map_or("nothing".into(), |own| {
                    format!("result A.cpp#1{mark}: {own}")
                });
                let state = left.map_or(own, str::to_owned);
                assert_eq!(bench.state(), state, "{reason} {kind:?}");
                bench.settle();
                assert_eq!(bench.state(), state, "{reason} {kind:?}");
                let warned = matches!(reclaim, Reclaim::Unconfirmed { .. });
                assert_eq!(bench.hub.warning_count(), usize::from(warned));
                // Only a result keeps the session.
                let kept = left.is_none() && state != "nothing";
                assert_eq!(bench.world.session(0).dropped.get(), !kept);
                assert!(bench.world.session(0).ends.get() <= 1);
            }
        }
    }
}

#[test]
fn a_warning_goes_only_when_a_later_session_settled_what_was_left() {
    let leave = |directory: Option<&str>| {
        let mut bench = Bench::running();
        (bench.last()).complete_with(EndKind::Finished, unconfirmed(directory));
        bench.poll();
        assert_eq!(bench.hub.warning_count(), 1);
        bench
    };
    // Neither a start nor its steps before the build, nor one that was not prepared.
    let mut bench = leave(Some("left"));
    bench.start("A1");
    let session = bench.last();
    session.add(Event::Preparing(PrepareStep::Checking));
    session.add(Event::Preparing(PrepareStep::WaitingForEarlier));
    session.complete_with(EndKind::StartFailed, Reclaim::NotStarted { files: None });
    bench.poll();
    assert_eq!(bench.state(), "result A.cpp#1: StartFailed");
    assert_eq!(bench.hub.warning_count(), 1);
    // Also while that session ends already.
    for ends in [false, true] {
        let mut bench = leave(Some("left"));
        bench.start("A1");
        if ends {
            bench.hub.dismiss();
        }
        (bench.last()).add(Event::Preparing(PrepareStep::Building));
        bench.poll();
        assert_eq!(bench.hub.warning_count(), 0);
        bench.last().complete(EndKind::Finished);
        bench.poll();
    }
    // Nobody can find what is left here.
    let mut bench = leave(None);
    bench.start("A1");
    (bench.last()).add(Event::Preparing(PrepareStep::Building));
    bench.last().complete(EndKind::Finished);
    bench.poll();
    assert_eq!(bench.hub.warning_count(), 1);

    // A next target asks the debugger once. That it cannot start stays as the result.
    let mut bench = Bench::ending();
    let session = bench.world.session(0);
    session.complete_with(EndKind::EndedByCaller, unconfirmed(Some("left")));
    bench.poll();
    assert_eq!(bench.state(), "running B.cpp#1");
    let refused = Reclaim::NotStarted { files: None };
    bench.last().complete_with(EndKind::StartFailed, refused);
    bench.settle();
    assert_eq!(bench.state(), "result B.cpp#1: StartFailed");
    assert_eq!(bench.hub.warning_count(), 1);
    assert_eq!(bench.world.start_requests.get(), 2);
}

#[test]
fn a_start_that_fails_leaves_the_reason() {
    let failing = |bench: Bench| {
        *bench.world.start_error.borrow_mut() = Some("no thread".into());
        bench
    };
    let mut bench = failing(Bench::new());
    bench.start("A1");
    // It is a result like any other, but of no source.
    for _ in 0..2 {
        assert_eq!(bench.state(), "result A.cpp#1: no thread");
        bench.write("A", "2");
        bench.saved("A");
        bench.settle();
    }
    bench.hub.dismiss();
    bench.poll();
    assert_eq!(bench.state(), "nothing");

    let mut bench = failing(Bench::ending());
    bench.completed(0);
    assert_eq!(bench.state(), "result B.cpp#1: no thread");
    assert_eq!(bench.world.start_requests.get(), 2);
}

/// An exit that ends the generations only asks: what follows comes with the next `poll`, which is
/// after the end of the generations.
#[test]
fn leaving_ends_what_belongs_to_the_ended_generations() {
    for home in [true, false] {
        let leave = |bench: &mut Bench| {
            if home {
                bench.hub.leave_all();
            } else {
                bench.hub.leave_contest(CONTEST);
            }
            bench.hub.generations.retired(bench.contest.scope());
            bench.poll();
        };
        let ending = "ending A.cpp#1";
        let benches = row(
            leave,
            ["nothing", "nothing", ending, ending, ending, ending],
        );
        for mut bench in benches.into_iter().skip(2) {
            bench.completed(0);
            assert_eq!(bench.state(), "nothing");
        }

        // A next target of another contest.
        let mut bench = Bench::running();
        let target = Bench::target_in(&bench.other, "A1");
        bench.hub.start(target).unwrap();
        leave(&mut bench);
        bench.completed(0);
        let state = if home {
            "nothing"
        } else {
            "running abc124/A.cpp#1"
        };
        assert_eq!(bench.state(), state);

        // The reason for an end that came before.
        let mut bench = Bench::running();
        bench.hub.generations.retired(bench.contest.scope());
        bench.poll();
        leave(&mut bench);
        bench.completed(0);
        assert_eq!(bench.state(), "nothing");
    }
}

#[test]
fn leaving_or_reloading_another_contest_changes_nothing() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        let state = bench.state();
        bench.hub.leave_contest(OTHER);
        bench.hub.generations.retired(bench.other.scope());
        bench.poll();
        assert_eq!(bench.state(), state, "{name}");
    }
}

#[test]
fn an_exit_waits_only_for_a_session_and_forces_it_once() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        bench.hub.request_exit();
        assert_eq!(bench.hub.is_active(), !matches!(name, "nothing" | "result"));
        bench.poll();
        if name == "result" {
            assert_eq!(bench.state(), "result A.cpp#1: Finished");
            continue;
        }
        if bench.hub.is_active() {
            assert_eq!(bench.state(), "ending A.cpp#1");
            for _ in 0..3 {
                bench.hub.force_end();
                bench.poll();
            }
            let session = bench.world.session(0);
            assert_eq!((session.ends.get(), session.forces.get()), (1, 1));
            assert!(bench.hub.is_active(), "until the end is confirmed");
            bench.completed(0);
        }
        assert!(!bench.hub.is_active());
        assert_eq!(bench.state(), "nothing", "{name}");
    }
}

#[test]
fn other_events_and_late_ones_of_an_earlier_session_change_nothing() {
    let generation = ExecutionGeneration::FIRST;
    let events = [
        Event::Preparing(PrepareStep::Checking),
        Event::Note("note".into()),
        Event::Claimed,
        Event::Launching { generation },
        Event::Started { generation, pid: 1 },
        Event::Output { generation },
        Event::Exited {
            generation,
            exit_code: 0,
        },
        Event::Expired { generation },
    ];
    for column in [Bench::running as fn() -> Bench, Bench::ending] {
        let mut bench = column();
        let state = bench.state();
        for event in &events {
            bench.world.session(0).add(event.clone());
        }
        bench.poll();
        assert_eq!(bench.state(), state);
        assert_eq!(bench.world.session(0).pending(), 0);
    }
    let mut bench = Bench::ending();
    bench.completed(0);
    let earlier = bench.world.session(0);
    earlier.publish("2");
    earlier.complete_with(EndKind::Finished, unconfirmed(Some("left")));
    bench.settle();
    assert_eq!(bench.state(), "running B.cpp#1");
    assert_eq!(bench.hub.warning_count(), 0);
    assert_eq!(earlier.pending(), 2, "nobody takes them any more");
}

#[test]
fn output_without_end_leaves_time_for_everything_else() {
    let mut bench = Bench::running();
    let session = bench.last();
    let flood = 3 * EVENTS_PER_POLL;
    for _ in 0..flood {
        session.add(Event::Output {
            generation: ExecutionGeneration::FIRST,
        });
    }
    bench.poll();
    assert_eq!(session.pending(), flood - EVENTS_PER_POLL);
    bench.hub.dismiss();
    assert_eq!(session.ends.get(), 1);
}

#[test]
fn of_several_requests_only_the_last_one_starts() {
    let mut bench = Bench::running();
    for name in ["B1", "C1", "A1", "B2", "A3", "A3"] {
        bench.start(name);
    }
    assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#3");
    bench.completed(0);
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#3");
    assert_eq!(bench.world.started(), 2);
    assert_eq!(requested(&bench, 1), ("A.cpp".into(), 3));

    // In one turn, before anything started.
    let mut bench = Bench::new();
    for name in ["A1", "B1", "C2"] {
        let target = bench.target(name);
        bench.hub.start(target).unwrap();
    }
    bench.poll();
    assert_eq!(bench.state(), "running C.cpp#2");
    assert_eq!(bench.world.started(), 1);
}

/// The table "操作が重なったときの動き" of the plan, as far as it is about the hub.
#[test]
fn what_is_done_last_counts() {
    // Save, then start: what was saved is debugged.
    let mut bench = Bench::running();
    bench.write("A", "2");
    bench.saved("A");
    bench.start("A1");
    bench.completed(0);
    bench.last().publish("2");
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#1");

    // Start, then save.
    bench.write("A", "3");
    bench.saved("A");
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#1!");
    // Start again: it is told no more, and the last save counts, also one while it waits.
    bench.start("A1");
    assert_eq!(bench.state(), "ending A.cpp#1! then A.cpp#1");
    bench.write("A", "4");
    bench.saved("A");
    bench.settle();
    assert_eq!(bench.state(), "ending A.cpp#1! then A.cpp#1");
    bench.completed(1);
    assert_eq!(bench.state(), "running A.cpp#1");
    bench.last().publish("4");
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#1");
    assert_eq!(bench.world.started(), 3);

    // Start, then the end before anything was built, and a save.
    for (withdraw, left) in [(true, "nothing"), (false, "running B.cpp#1")] {
        let mut bench = Bench::building();
        if withdraw {
            bench.hub.dismiss();
        } else {
            bench.start("B1");
        }
        bench.saved("A");
        bench.completed(0);
        bench.settle();
        assert_eq!(bench.state(), left);
    }

    // Another target, then a save of the first source, or of its own.
    for problem in ["A", "B"] {
        let mut bench = Bench::ending();
        bench.write(problem, "2");
        bench.saved(problem);
        bench.settle();
        assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");
        bench.completed(0);
        assert_eq!(bench.state(), "running B.cpp#1");
        let built = if problem == "B" { "2" } else { "1" };
        bench.last().publish(built);
        bench.settle();
        assert_eq!(bench.state(), "running B.cpp#1");
    }
}

fn not_built(source_sha256: &str) -> DebuggerError {
    DebuggerError::Build {
        message: "no".into(),
        output: String::new(),
        source_sha256: source_sha256.into(),
    }
}

/// The table "準備中に保存したとき" of the plan. The save is noticed before what follows it, with it,
/// after it, or never.
#[test]
fn a_save_during_the_preparation_is_told_whenever_it_comes_and_is_noticed() {
    const FIRST: ExecutionGeneration = ExecutionGeneration::FIRST;
    type Then = fn(&StandInSession);
    // What happened before the save, what follows it, and what is told then.
    let rows: [(&str, &[Then], Then, &str); 6] = [
        // The program is made from what was saved.
        (
            "before the build",
            &[],
            |it| it.publish("2"),
            "running A.cpp#1",
        ),
        // Told by the debugger, or by the compiler because of what is in it.
        (
            "during the build",
            &[],
            |it| it.fail(not_built("1")),
            "result A.cpp#1!: StartFailed",
        ),
        (
            "after the build",
            &[|it| it.publish("1")],
            |it| it.complete(EndKind::StartFailed),
            "result A.cpp#1!: StartFailed",
        ),
        (
            "after VS Code took it",
            &[|it| it.publish("1"), |it| it.add(Event::Claimed)],
            |it| it.complete(EndKind::StartFailed),
            "result A.cpp#1!: StartFailed",
        ),
        // Nothing looks at the source between the last check and the start.
        (
            "right before the start",
            &[|it| it.publish("1"), |it| it.add(Event::Claimed)],
            |it| it.add(Event::Launching { generation: FIRST }),
            "running A.cpp#1!",
        ),
        (
            "after the start",
            &[
                |it| it.publish("1"),
                |it| it.add(Event::Launching { generation: FIRST }),
            ],
            |it| {
                it.add(Event::Started {
                    generation: FIRST,
                    pid: 1,
                });
            },
            "running A.cpp#1!",
        ),
    ];
    for (when, before, then, told) in rows {
        for noticed in ["before", "with", "after", "never"] {
            // The last one: nothing follows from which the hub could know.
            if when == "after the start" && noticed == "never" {
                continue;
            }
            for settles in [false, true] {
                let mut bench = Bench::building();
                for step in before {
                    step(&bench.last());
                    bench.settle();
                }
                bench.write("A", "2");
                if noticed == "before" {
                    bench.saved("A");
                    if settles {
                        bench.settle();
                    }
                }
                then(&bench.last());
                if noticed == "with" {
                    bench.mark(CONTEST, "A.cpp");
                }
                bench.poll();
                if noticed == "after" {
                    if settles {
                        bench.settle();
                    }
                    bench.saved("A");
                }
                bench.settle();
                assert_eq!(bench.state(), told, "{when}, noticed {noticed}");

                // Back to what was built, or to what was saved.
                let built = if told.contains('!') { "1" } else { "2" };
                for (content, is_told) in [(built, false), ("3", true), (built, false)] {
                    bench.write("A", content);
                    bench.saved("A");
                    bench.settle();
                    assert_eq!(bench.state().contains('!'), is_told, "{when}");
                }
            }
        }
    }
}

#[test]
fn a_failure_that_has_no_content_tells_nothing_about_the_source() {
    let failures = [
        DebuggerError::Target("source file not found: A.cpp".into()),
        DebuggerError::Environment("no gdb".into()),
        DebuggerError::Busy("busy".into()),
        DebuggerError::Cancelled,
    ];
    for failure in failures {
        // Of what was debugged before, something was told.
        let mut bench = Bench::running();
        bench.write("A", "2");
        bench.saved("A");
        bench.settle();
        assert_eq!(bench.state(), "running A.cpp#1!");
        bench.start("A1");
        bench.completed(0);
        bench.last().fail(failure);
        for content in ["2", "1", "3"] {
            bench.write("A", content);
            bench.saved("A");
            bench.settle();
            assert_eq!(bench.state(), "result A.cpp#1: StartFailed");
        }
    }
}

/// A source that is gone is told like one that is another, and nothing ends for it.
#[test]
fn a_source_that_is_removed_and_written_again_is_told_as_what_it_is() {
    for column in [Bench::running as fn() -> Bench, Bench::result] {
        for (content, mark) in [("1", ""), ("2", "!")] {
            let mut bench = column();
            let state = |mark| column().state().replace("#1", &format!("#1{mark}"));
            bench.finds("A", Found::Missing);
            bench.saved("A");
            // Not before that is certain.
            assert_eq!(bench.state(), state(""));
            bench.settle();
            assert_eq!(bench.state(), state("!"));
            bench.write("A", content);
            bench.saved("A");
            assert_eq!(bench.state(), state("!"));
            bench.settle();
            assert_eq!(bench.state(), state(mark));
        }
    }

    // The next target starts without it, and the debugger says what is wrong.
    let mut bench = Bench::ending();
    bench.finds("B", Found::Missing);
    bench.saved("B");
    bench.settle();
    assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "running B.cpp#1");
    let missing = "source file not found: B.cpp";
    bench.last().fail(DebuggerError::Target(missing.into()));
    bench.settle();
    assert_eq!(bench.state(), "result B.cpp#1: StartFailed");
    let current = bench.hub.current().unwrap();
    let CurrentState::Ended(completion) = current.state else {
        panic!("a completion");
    };
    assert_eq!(completion.reason.to_string(), missing);
}

#[test]
fn a_source_settles_only_when_two_reads_apart_agree() {
    let source = path(CONTEST, "A.cpp");
    for before in [Found::Same, Found::Changed, Found::Unreadable] {
        let mut bench = Bench::running();
        bench.finds("A", before);
        bench.saved("A");
        bench.settle();
        let state = format!("running A.cpp#1{}", before.mark());
        bench.world.stick(source.clone());
        let answer = |bench: &mut Bench, content: &str| {
            let content = match content {
                "missing" => SourceContent::Missing,
                content => SourceContent::Sha256(content.into()),
            };
            bench.world.answer(&source, Some(content));
            bench.poll();
        };
        // Empty and half written while it is saved, and gone while it is replaced. What was told
        // before stays meanwhile.
        bench.saved("A");
        for content in ["empty", "half", "missing", "1"] {
            answer(&mut bench, content);
            assert_eq!(bench.world.waiting(&source), 0);
            // Not before the time between two reads is over.
            bench.pass(SETTLE_GAP - Duration::from_millis(1));
            assert_eq!(bench.world.waiting(&source), 0);
            bench.pass(Duration::from_millis(1));
            assert_eq!(bench.world.waiting(&source), 1);
            assert!(bench.hub.check.is_some());
            assert_eq!(bench.state(), state);
        }
        answer(&mut bench, "1");
        assert!(bench.hub.check.is_none());
        assert_eq!(bench.state(), "running A.cpp#1");
    }
}

#[test]
fn a_save_during_a_look_is_seen_by_a_read_after_it() {
    let source = path(CONTEST, "A.cpp");
    let mut bench = Bench::running();
    bench.world.stick(source.clone());
    bench.saved("A");
    let one = || Some(SourceContent::Sha256("1".into()));
    bench.world.answer(&source, one());
    bench.poll();
    bench.pass(SETTLE_GAP);
    // The second read began before this: neither it nor the one before count any more.
    bench.saved("A");
    assert_eq!(bench.world.waiting(&source), 1, "one read at a time");
    bench.world.answer(&source, one());
    bench.poll();
    assert!(bench.hub.check.is_some());
    for _ in 0..2 {
        let two = SourceContent::Sha256("2".into());
        bench.world.answer(&source, Some(two));
        bench.poll();
        bench.pass(SETTLE_GAP);
    }
    assert_eq!(bench.state(), "running A.cpp#1!");
}

#[test]
fn a_read_without_an_answer_counts_as_unreadable() {
    let source = path(CONTEST, "A.cpp");
    let mut bench = Bench::running();
    bench.world.stick(source.clone());
    bench.saved("A");
    for _ in 0..2 {
        bench.world.answer(&source, None);
        bench.poll();
        bench.pass(SETTLE_GAP);
    }
    assert_eq!(bench.state(), "running A.cpp#1?");
}

#[test]
fn a_source_that_never_settles_is_given_up_and_does_not_block_another() {
    let source = path(CONTEST, "A.cpp");
    let mut bench = Bench::running();
    bench.world.stick(source.clone());
    bench.saved("A");
    // Every save has the whole time.
    for _ in 0..4 {
        bench.pass(SETTLE_LIMIT - Duration::from_millis(1));
        assert_eq!(bench.state(), "running A.cpp#1");
        bench.saved("A");
    }
    bench.pass(SETTLE_LIMIT - Duration::from_millis(1));
    assert_eq!(bench.state(), "running A.cpp#1");
    bench.pass(Duration::from_millis(1));
    assert_eq!(bench.state(), "running A.cpp#1?");
    // The next save waits for the read that hangs.
    bench.saved("A");
    bench.pass(SETTLE_LIMIT / 2);
    assert_eq!(bench.world.waiting(&source), 1);
    assert!(bench.hub.check.is_some());

    bench.start("B1");
    bench.completed(0);
    bench.last().publish("1");
    bench.write("B", "2");
    bench.saved("B");
    bench.settle();
    assert_eq!(bench.state(), "running B.cpp#1!");

    // Its late answer belongs to nothing.
    bench.world.answer(&source, Some(SourceContent::Missing));
    bench.poll();
    assert_eq!(bench.state(), "running B.cpp#1!");
}

/// The last save of many comes right before the time of the first one is over.
#[test]
fn saves_until_the_limit_end_with_what_is_true() {
    for (last, mark) in [("1", ""), ("2", "!")] {
        for before in [Duration::ZERO, Duration::from_millis(1), SETTLE_GAP] {
            for step in [Duration::from_millis(50), Duration::from_millis(400)] {
                let mut bench = Bench::running();
                let first = bench.now;
                let mut count = 0;
                while bench.now + step < first + SETTLE_LIMIT - before {
                    count += 1;
                    bench.write("A", &format!("half {count}"));
                    bench.saved("A");
                    bench.pass(step);
                    assert!(!bench.state().contains('?'), "saves go on");
                }
                bench.now = first + SETTLE_LIMIT - before;
                bench.write("A", last);
                bench.saved("A");
                bench.settle();
                let state = format!("running A.cpp#1{mark}");
                assert_eq!(bench.state(), state, "{before:?} {step:?}");
                bench.pass(SETTLE_LIMIT);
                assert_eq!(bench.state(), state);
            }
        }
    }
    // A file that changes without notices is given up in time, and the next save tells it.
    let mut bench = Bench::running();
    let first = bench.now;
    bench.saved("A");
    for count in 0.. {
        bench.write("A", &format!("part {count}"));
        bench.pass(SETTLE_GAP);
        if bench.state() == "running A.cpp#1?" {
            break;
        }
        assert!(bench.now < first + SETTLE_LIMIT);
    }
    bench.saved("A");
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#1!");
}

/// No step waits for a look at a source: not a start, not an end, and not a result.
#[test]
fn nothing_waits_for_a_source_that_hangs() {
    let hangs = |problems: &[&str]| {
        let mut bench = Bench::running();
        for problem in problems {
            (bench.world).stick(path(CONTEST, &format!("{problem}.cpp")));
        }
        bench.saved("A");
        assert!(bench.hub.check.is_some());
        bench
    };
    let mut bench = hangs(&["A", "B"]);
    bench.start("B1");
    bench.saved("B");
    bench.completed(0);
    assert_eq!(bench.state(), "running B.cpp#1");

    let mut bench = hangs(&["A"]);
    bench.start("A1");
    bench.completed(0);
    assert_eq!(bench.state(), "running A.cpp#1");
    bench.last().publish("1");
    bench.last().complete(EndKind::Finished);
    bench.poll();
    assert_eq!(bench.state(), "result A.cpp#1: Finished");

    for leave in [
        DebugHub::dismiss,
        DebugHub::leave_all,
        DebugHub::request_exit,
    ] {
        let mut bench = hangs(&["A"]);
        leave(&mut bench.hub);
        bench.completed(0);
        assert_eq!(bench.state(), "nothing");
        assert!(!bench.hub.is_active());
    }
}

/// A request that takes the place of the result has the same end as any other next target.
#[test]
fn a_request_during_the_reclaim_can_be_withdrawn_like_any_other() {
    for (name, withdraw) in [
        ("dismissed", DebugHub::dismiss as fn(&mut DebugHub)),
        ("home", DebugHub::leave_all),
    ] {
        let mut bench = Bench::reclaiming();
        bench.start("A1");
        withdraw(&mut bench.hub);
        bench.poll();
        assert_eq!(bench.state(), "ending A.cpp#1", "{name}");
        bench.last().complete(EndKind::Finished);
        bench.settle();
        assert_eq!(bench.state(), "nothing");
        assert_eq!(bench.world.started(), 1);
    }
}

/// A save during the reclaim is compared with what was debugged, before or after the completion.
#[test]
fn a_save_during_the_reclaim_is_told_beside_the_result() {
    for settles_first in [true, false] {
        for found in Found::ALL {
            let mut bench = Bench::reclaiming();
            bench.finds("A", found);
            bench.saved("A");
            if settles_first {
                bench.settle();
            }
            bench.last().complete(EndKind::Finished);
            bench.settle();
            let state = format!("result A.cpp#1{}: Finished", found.mark());
            assert_eq!(bench.state(), state);
        }
    }

    // Without a result there is nothing to tell it of.
    let mut bench = Bench::running();
    bench.mark(CONTEST, "A.cpp");
    bench.last().complete(EndKind::StoppedInEditor);
    bench.poll();
    assert_eq!(bench.state(), "nothing");
    assert!(bench.hub.check.is_none());
}

/// The hub of the systems without a debugger has what the Watch uses of this one.
#[test]
fn without_a_debugger_nothing_is_ever_debugged() {
    let mut hub = super::unavailable::DebugHub::default();
    let generation = RunGeneration::new(CONTEST);
    hub.generations().registered(generation.scope());
    let source = SourceName::fixture(&["A"], "A.cpp");
    hub.debugged_source().changed(CONTEST, &source);
    hub.leave_contest(CONTEST);
    hub.leave_all();
    hub.dismiss();
    hub.request_exit();
    hub.force_end();
    hub.poll(Instant::now());
    assert!(!hub.is_active());
    assert!(hub.target().is_none());
    assert!(hub.generations().is_registered(generation.scope()));
}
