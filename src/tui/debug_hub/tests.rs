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

/// What a test finds in the source after a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    Same,
    Changed,
    Missing,
    Unreadable,
}

impl Found {
    const ALL: [Self; 4] = [Self::Same, Self::Changed, Self::Missing, Self::Unreadable];
}

impl Bench {
    /// Nothing is debugged, and every source has the content `1`.
    fn new() -> Self {
        let (world, hub) = StandIn::new();
        let [contest, other] = [CONTEST, OTHER].map(RunGeneration::new);
        hub.holds.registered(&contest);
        hub.holds.registered(&other);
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
        bench.world.last().publish("1");
        bench.world.last().complete(EndKind::Finished);
        bench.poll();
        assert_eq!(bench.state(), "result A.cpp#1: Finished");
        bench
    }

    /// A is debugged, and its baseline is known.
    fn running() -> Self {
        let mut bench = Self::new();
        bench.start("A1");
        bench.settle();
        assert_eq!(bench.state(), "running A.cpp#1");
        bench
    }

    /// The program of A ended by itself, and what is left of it is still looked at.
    fn reclaiming() -> Self {
        let mut bench = Self::running();
        bench.last().publish("1");
        bench.last().reclaim();
        bench.poll();
        assert_eq!(bench.state(), "reclaiming A.cpp#1");
        bench
    }

    /// A ends for B, whose baseline is known.
    fn ending() -> Self {
        let mut bench = Self::running();
        bench.start("B1");
        bench.settle();
        assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");
        bench
    }

    /// A ended, and B waits for its comparison.
    fn waiting() -> Self {
        let mut bench = Self::ending();
        bench.saved("B");
        bench.completed(0);
        assert_eq!(bench.state(), "waiting B.cpp#1");
        assert_eq!(bench.held(), Some("abc123/B.cpp".into()));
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
        assert_eq!(self.hub.start(target, self.now), Ok(()));
        self.poll();
    }

    /// Debugs the present target anew, if there is one.
    #[track_caller]
    fn restart(&mut self) {
        if let Some(target) = self.hub.target().cloned() {
            assert_eq!(self.hub.restart(target, self.now), Ok(()));
        }
        self.poll();
    }

    fn write(&self, problem: &str, content: &str) {
        self.world
            .write(path(CONTEST, &format!("{problem}.cpp")), content);
    }

    /// The notice of a save, maybe a late one.
    fn saved(&mut self, problem: &str) {
        self.saved_in(CONTEST, problem);
    }

    fn saved_in(&mut self, contest: &str, problem: &str) {
        let source = SourceName::fixture(&[problem], &format!("{problem}.cpp"));
        self.hub
            .source_changed(contest, &task_id(contest, problem), &source, self.now);
    }

    fn finds(&mut self, problem: &str, found: Found) {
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
        let hub = &self.hub;
        if hub.next.is_some() {
            // Otherwise the next one could wait forever.
            assert!(
                (hub.session.as_ref())
                    .is_none_or(|it| it.ending.as_ref().is_some_and(|ending| ending.asked))
            );
        }
        let held = match (&hub.session, &hub.next, &hub.result) {
            (Some(active), _, _) => Some(&active.subject),
            (None, Some(next), _) => Some(next),
            (None, None, Some(result)) => (hub.check.as_ref())
                .is_some_and(|check| check.cause == Cause::SameTarget)
                .then_some(&result.subject),
            (None, None, None) => {
                assert!(hub.check.is_none());
                None
            }
        };
        let held = held.map(|subject| {
            let target = &subject.target;
            let contest = target.run.scope.contest_id();
            format!("{contest}/{}", target.source().file_name())
        });
        assert_eq!(self.held(), held);
    }

    fn held(&self) -> Option<String> {
        (self.hub.holds.held()).map(|(contest, source)| format!("{contest}/{source}"))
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

/// The columns of the table in the plan, with the case of a result for the first one.
/// "reclaiming" is a session that runs no more, although atc did not ask for its end.
const COLUMNS: [Column; 6] = [
    ("nothing", Bench::new),
    ("result", Bench::result),
    ("running", Bench::running),
    ("reclaiming", Bench::reclaiming),
    ("ending", Bench::ending),
    ("waiting", Bench::waiting),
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
            [&running, &running, &ending, &ending, &ending, &running],
        );
        for (mut bench, (name, _)) in benches.into_iter().zip(COLUMNS) {
            bench.settle();
            if matches!(name, "running" | "reclaiming" | "ending") {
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

#[test]
fn the_same_target_starts_anew_unless_it_runs() {
    row(
        |bench| bench.start("A1"),
        [
            "running A.cpp#1",
            "running A.cpp#1",
            "running A.cpp#1",
            "ending A.cpp#1 then A.cpp#1",
            "ending A.cpp#1 then A.cpp#1",
            "running A.cpp#1",
        ],
    );
    // The same as the next one.
    for (column, state) in [
        (
            Bench::ending as fn() -> Bench,
            "ending A.cpp#1 then B.cpp#1",
        ),
        (Bench::waiting, "running B.cpp#1"),
    ] {
        let mut bench = column();
        bench.write("B", "2");
        bench.start("B1");
        assert_eq!(bench.state(), state);
        // The content of this request counts, not that of the earlier one.
        bench.settle();
        bench.saved("B");
        bench.settle();
        assert_eq!(bench.state(), state);
    }
}

#[test]
fn the_same_target_that_runs_starts_anew_only_with_another_content() {
    for (found, state) in [
        (Found::Same, "running A.cpp#1"),
        (Found::Changed, "ending A.cpp#1 then A.cpp#1"),
        (Found::Missing, "ending A.cpp#1"),
        (Found::Unreadable, "running A.cpp#1?"),
    ] {
        let mut bench = Bench::running();
        bench.finds("A", found);
        bench.start("A1");
        assert_eq!(bench.state(), "running A.cpp#1", "not compared yet");
        bench.settle();
        assert_eq!(bench.state(), state);
        assert_eq!(bench.world.started(), 1);
        if found == Found::Changed {
            // The late notice of the save that it found is no change for the new session.
            bench.saved("A");
            bench.completed(0);
            assert_eq!(bench.state(), "waiting A.cpp#1");
            bench.settle();
            assert_eq!(bench.state(), "running A.cpp#1");
            bench.last().publish("2");
            bench.saved("A");
            bench.settle();
            assert_eq!(bench.state(), "running A.cpp#1");
        }
    }
}

#[test]
fn a_restart_debugs_the_present_target_whatever_its_content() {
    let benches = row(
        Bench::restart,
        [
            "nothing",
            "running A.cpp#1",
            "ending A.cpp#1 then A.cpp#1",
            "ending A.cpp#1 then A.cpp#1",
            "ending A.cpp#1 then B.cpp#1",
            "running B.cpp#1",
        ],
    );
    let [_, _, running, reclaiming, _, _] = benches;
    for mut bench in [running, reclaiming] {
        bench.completed(0);
        assert_eq!(bench.state(), "running A.cpp#1");
        assert_eq!(bench.world.started(), 2);
    }

    // What is ending already is no present target any more, but can be asked for like any other.
    let mut bench = Bench::running();
    bench.hub.dismiss();
    assert!(bench.hub.target().is_none());
    let target = bench.target("A1");
    assert_eq!(bench.hub.restart(target, bench.now), Ok(()));
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#1");
    assert_eq!(bench.world.session(0).ends.get(), 1);
}

#[test]
fn a_target_of_an_ended_generation_is_refused_and_changes_nothing() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        let state = bench.state();
        bench.hub.holds.retired(bench.other.scope());
        for source in ["A1", "B1", "C1"] {
            let target = Bench::target_in(&bench.other, source);
            let refused = bench.hub.start(target, bench.now);
            assert_eq!(refused, Err(GenerationEnded), "{name}");
        }
        bench.poll();
        assert_eq!(bench.state(), state);

        // A restart starts as well. The refusal comes before the hub notices the end by itself.
        bench.hub.holds.retired(bench.contest.scope());
        let refused = bench.hub.restart(bench.target("A1"), bench.now);
        assert_eq!(refused, Err(GenerationEnded), "{name}");
        assert_eq!(bench.state(), state);
    }
}

#[test]
fn dismissing_ends_everything_but_the_warnings() {
    let benches = row(
        |bench| {
            bench.hub.warnings.push(ReclaimWarning {
                directory: Some("left".into()),
                detail: "left".into(),
            });
            bench.hub.dismiss();
            bench.poll();
        },
        [
            "nothing",
            "nothing",
            "ending A.cpp#1",
            "ending A.cpp#1",
            "ending A.cpp#1",
            "nothing",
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

#[test]
fn only_a_save_of_the_compared_source_is_looked_at() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        let state = bench.state();
        let compared = match name {
            "nothing" => "",
            "result" | "running" | "reclaiming" => "A",
            _ => "B",
        };
        for problem in ["A", "B", "C"] {
            bench.saved_in(OTHER, problem);
            if problem != compared {
                bench.saved(problem);
            }
        }
        let alternate = SourceName::fixture(&["A"], "A.2.cpp");
        let task = task_id(CONTEST, "A");
        (bench.hub).source_changed(CONTEST, &task, &alternate, bench.now);
        let reads = bench.world.reads.get();
        bench.poll();
        assert_eq!(bench.world.reads.get(), reads, "{name}");
        assert_eq!(bench.state(), state);
        assert_eq!(bench.hub.check.is_some(), name == "waiting");
    }
}

#[test]
fn a_save_is_decided_by_the_content_alone() {
    for found in Found::ALL {
        let (result, running, reclaiming, ending, waiting) = match found {
            Found::Same => (
                "result A.cpp#1: Finished",
                "running A.cpp#1",
                "reclaiming A.cpp#1",
                "ending A.cpp#1 then B.cpp#1",
                "running B.cpp#1",
            ),
            Found::Changed | Found::Missing => (
                "nothing",
                "ending A.cpp#1",
                "ending A.cpp#1",
                "ending A.cpp#1",
                "nothing",
            ),
            Found::Unreadable => (
                "result A.cpp#1?: Finished",
                "running A.cpp#1?",
                "reclaiming A.cpp#1?",
                "ending A.cpp#1 then B.cpp#1?",
                "running B.cpp#1?",
            ),
        };
        let benches = row(
            |bench| {
                for problem in ["A", "B"] {
                    bench.finds(problem, found);
                    bench.saved(problem);
                }
                bench.settle();
            },
            ["nothing", result, running, reclaiming, ending, waiting],
        );
        for mut bench in benches {
            if bench.state() == "ending A.cpp#1" {
                bench.completed(0);
                assert_eq!(bench.state(), "nothing", "{found:?}");
            }
        }
        // The next save that can be read settles it.
        let mut bench = Bench::running();
        bench.finds("A", found);
        bench.saved("A");
        bench.settle();
        bench.finds("A", Found::Same);
        bench.saved("A");
        bench.settle();
        let ended = matches!(found, Found::Changed | Found::Missing);
        assert_eq!(bench.state() == "running A.cpp#1", !ended);
    }
}

#[test]
fn a_generation_that_ends_takes_its_debugging_with_it_and_leaves_the_reason() {
    let benches = row(
        |bench| {
            bench.hub.holds.retired(bench.contest.scope());
            bench.poll();
        },
        [
            "nothing",
            "result A.cpp#1: generation ended",
            "ending A.cpp#1",
            "ending A.cpp#1",
            "ending A.cpp#1",
            "result B.cpp#1: generation ended",
        ],
    );
    let [_, result, running, reclaiming, ending, waiting] = benches;
    for (mut bench, left) in [(running, "A"), (reclaiming, "A"), (ending, "B")] {
        bench.completed(0);
        let state = format!("result {left}.cpp#1: generation ended");
        assert_eq!(bench.state(), state);
        bench.settle();
        assert_eq!(bench.state(), state);
    }
    for mut bench in [result, waiting] {
        bench.settle();
        assert!(bench.state().contains("generation ended"));
        bench.hub.dismiss();
        bench.poll();
        assert_eq!(bench.state(), "nothing");
    }

    // Only that of the next target: the session ends for it already.
    let mut bench = Bench::running();
    let target = Bench::target_in(&bench.other, "A1");
    bench.hub.start(target, bench.now).unwrap();
    bench.hub.holds.retired(bench.other.scope());
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "result abc124/A.cpp#1: generation ended");

    // Only that of the session, which ends already: the next one stays.
    let mut bench = Bench::running();
    let target = Bench::target_in(&bench.other, "A1");
    bench.hub.start(target, bench.now).unwrap();
    bench.hub.holds.retired(bench.contest.scope());
    bench.poll();
    bench.completed(0);
    assert_eq!(bench.state(), "running abc124/A.cpp#1");

    // A reason goes away like any result, and does not stay for the next generation.
    let mut bench = Bench::result();
    bench.hub.holds.retired(bench.contest.scope());
    bench.poll();
    let next = RunGeneration::new(CONTEST);
    bench.hub.holds.registered(&next);
    bench.poll();
    let ended = bench.hub.target().unwrap().clone();
    assert_eq!(bench.hub.restart(ended, bench.now), Err(GenerationEnded));
    // The view makes the target anew, in its own generation.
    bench.contest = next;
    let target = bench.target("A1");
    assert_eq!(bench.hub.restart(target, bench.now), Ok(()));
    bench.poll();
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
        ("dismissed", |it| it.hub.dismiss(), Some("nothing")),
        ("home", |it| it.hub.leave_all(), Some("nothing")),
        (
            "refresh",
            |it| it.hub.leave_contest(CONTEST),
            Some("nothing"),
        ),
        ("exit", |it| it.hub.request_exit(), Some("nothing")),
        (
            "save",
            |it| {
                it.write("A", "2");
                it.saved("A");
                it.settle();
            },
            Some("nothing"),
        ),
        ("another", |it| it.start("B1"), Some("running B.cpp#1")),
        (
            "generation",
            |it| {
                it.hub.holds.retired(it.contest.scope());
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
                let own = own.map_or("nothing".into(), |own| format!("result A.cpp#1: {own}"));
                let state = left.map_or(own, str::to_owned);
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
fn a_program_of_another_content_than_the_baseline_is_not_debugged() {
    // The baseline of A is 1. The source is that again by the time the program is there.
    let mut bench = Bench::running();
    bench.last().publish("2");
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "nothing");

    // The same content, and a session that ends already.
    let mut bench = Bench::running();
    bench.last().publish("1");
    bench.poll();
    assert_eq!(bench.state(), "running A.cpp#1");
    let mut bench = Bench::ending();
    bench.world.session(0).publish("2");
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");

    // The same target was asked for again meanwhile: that is later, so it is what is debugged.
    let mut bench = Bench::running();
    bench.start("A1");
    bench.last().publish("2");
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "running A.cpp#1");
    assert_eq!(bench.world.started(), 2);
}

#[test]
fn without_a_baseline_the_built_content_becomes_it() {
    let source = path(CONTEST, "A.cpp");
    // Nothing was read when the program was there: the read in progress is a comparison then.
    for (found, state) in [
        ("1", "running A.cpp#1"),
        ("2", "ending A.cpp#1"),
        ("missing", "ending A.cpp#1"),
        ("late", "running A.cpp#1?"),
    ] {
        let mut bench = Bench::new();
        bench.world.stick(source.clone());
        bench.start("A1");
        bench.last().publish("1");
        bench.poll();
        for _ in 0..2 {
            let content = match found {
                "missing" => SourceContent::Missing,
                "late" => break,
                content => SourceContent::Sha256(content.into()),
            };
            bench.world.answer(&source, Some(content));
            bench.poll();
            bench.pass(SETTLE_GAP);
        }
        if found == "late" {
            bench.pass(SETTLE_LIMIT);
        }
        assert_eq!(bench.state(), state, "{found}");
    }

    // The read for the baseline failed before.
    let mut bench = Bench::new();
    bench.finds("A", Found::Unreadable);
    bench.start("A1");
    bench.settle();
    assert!(bench.hub.check.is_none());
    assert_eq!(bench.state(), "running A.cpp#1", "no save was compared");
    bench.last().publish("1");
    bench.poll();
    bench.write("A", "2");
    bench.saved("A");
    bench.settle();
    assert_eq!(bench.state(), "ending A.cpp#1");
}

#[test]
fn without_a_baseline_what_a_save_finds_becomes_it() {
    for (again, found, state) in [
        (false, Found::Changed, "running A.cpp#1"),
        (true, Found::Changed, "running A.cpp#1"),
        (false, Found::Missing, "ending A.cpp#1"),
        (true, Found::Missing, "ending A.cpp#1"),
        (false, Found::Unreadable, "running A.cpp#1?"),
        (true, Found::Unreadable, "running A.cpp#1?"),
    ] {
        let mut bench = Bench::new();
        bench.start("A1");
        bench.finds("A", found);
        if again {
            bench.start("A1");
        } else {
            bench.saved("A");
        }
        bench.settle();
        assert_eq!(bench.state(), state, "{found:?} {again}");
        if found == Found::Changed {
            assert_eq!(bench.hub.compared().unwrap().baseline, Some("2".into()));
        }
    }
    // A source that is not there at the start is a matter of the debugger, which says why.
    let mut bench = Bench::new();
    bench.finds("A", Found::Missing);
    bench.start("A1");
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#1");
}

#[test]
fn a_start_that_fails_leaves_the_reason_and_no_hold() {
    let failing = |mut bench: Bench| {
        *bench.world.start_error.borrow_mut() = Some("no thread".into());
        bench.settle();
        bench
    };
    let mut bench = failing(Bench::new());
    bench.start("A1");
    assert_eq!(bench.state(), "result A.cpp#1: no thread");
    // It is a result like any other.
    bench.settle();
    bench.write("A", "2");
    bench.saved("A");
    bench.settle();
    assert_eq!(bench.state(), "nothing");

    let bench = failing(Bench::waiting());
    assert_eq!(bench.state(), "result B.cpp#1: no thread");
    let mut bench = failing(Bench::ending());
    bench.completed(0);
    assert_eq!(bench.state(), "result B.cpp#1: no thread");
    assert_eq!(bench.world.start_requests.get(), 2);
}

/// An exit that ends the generations only asks: what is held stays held until the next `poll`,
/// which comes after the end of the generations.
#[test]
fn leaving_ends_what_belongs_to_the_ended_generations() {
    for home in [true, false] {
        let leave = |bench: &mut Bench| {
            let held = bench.held();
            if home {
                bench.hub.leave_all();
            } else {
                bench.hub.leave_contest(CONTEST);
            }
            assert_eq!(bench.held(), held);
            bench.hub.holds.retired(bench.contest.scope());
            bench.poll();
        };
        let benches = row(
            leave,
            [
                "nothing",
                "nothing",
                "ending A.cpp#1",
                "ending A.cpp#1",
                "ending A.cpp#1",
                "nothing",
            ],
        );
        let [_, _, running, reclaiming, ending, _] = benches;
        for mut bench in [running, reclaiming, ending] {
            bench.completed(0);
            assert_eq!(bench.state(), "nothing");
        }

        // A next target of another contest.
        let mut bench = Bench::running();
        let target = Bench::target_in(&bench.other, "A1");
        bench.hub.start(target, bench.now).unwrap();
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
        bench.hub.holds.retired(bench.contest.scope());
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
        bench.hub.holds.retired(bench.other.scope());
        bench.poll();
        assert_eq!(bench.state(), state, "{name}");
    }
}

#[test]
fn an_exit_waits_only_for_a_session_and_forces_it_once() {
    for (name, column) in COLUMNS {
        let mut bench = column();
        bench.hub.request_exit();
        let active = matches!(name, "running" | "reclaiming" | "ending");
        assert_eq!(bench.hub.is_active(), active);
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
    assert_eq!(earlier.pending(), 3, "nobody takes them any more");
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
    for name in ["B1", "C1", "A1", "B2", "A3"] {
        bench.start(name);
    }
    bench.restart();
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
        bench.hub.start(target, bench.now).unwrap();
    }
    bench.poll();
    assert_eq!(bench.state(), "running C.cpp#2");
    assert_eq!(bench.world.started(), 1);
}

/// The table "操作が重なったとき" of the specification.
#[test]
fn what_is_done_last_counts() {
    // Restart, then save another content.
    let mut bench = Bench::running();
    bench.restart();
    bench.settle();
    bench.write("A", "2");
    bench.saved("A");
    bench.settle();
    bench.completed(0);
    assert_eq!(bench.state(), "nothing");

    // Save another content, then start.
    let mut bench = Bench::running();
    bench.write("A", "2");
    bench.saved("A");
    bench.start("A1");
    bench.settle();
    bench.completed(0);
    bench.settle();
    assert_eq!(bench.state(), "running A.cpp#1");

    // Another target, then save the first source: it only waits for the end.
    let mut bench = Bench::ending();
    bench.write("A", "2");
    bench.saved("A");
    bench.settle();
    assert_eq!(bench.state(), "ending A.cpp#1 then B.cpp#1");
    assert_eq!(bench.held(), Some("abc123/A.cpp".into()));
    bench.completed(0);
    assert_eq!(bench.held(), Some("abc123/B.cpp".into()));

    // Another target, then save that. The other rows are in the tests of the states.
    let mut bench = Bench::ending();
    bench.write("B", "2");
    bench.saved("B");
    bench.settle();
    bench.completed(0);
    assert_eq!(bench.state(), "nothing");
}

#[test]
fn a_source_settles_only_when_two_reads_apart_agree() {
    let source = path(CONTEST, "A.cpp");
    let mut bench = Bench::running();
    bench.world.stick(source.clone());
    let answer = |bench: &mut Bench, content: &str| {
        let content = match content {
            "missing" => SourceContent::Missing,
            content => SourceContent::Sha256(content.into()),
        };
        bench.world.answer(&source, Some(content));
        bench.poll();
    };
    // Empty and half written while it is saved, and gone while it is replaced.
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
    }
    answer(&mut bench, "1");
    assert!(bench.hub.check.is_none());
    assert_eq!(bench.state(), "running A.cpp#1");
}

#[test]
fn a_save_during_a_look_is_seen_by_a_read_after_it() {
    let source = path(CONTEST, "A.cpp");
    for again in [false, true] {
        let mut bench = Bench::running();
        bench.world.stick(source.clone());
        bench.saved("A");
        let one = || Some(SourceContent::Sha256("1".into()));
        bench.world.answer(&source, one());
        bench.poll();
        bench.pass(SETTLE_GAP);
        // The second read began before this: neither it nor the one before count any more.
        if again {
            bench.start("A1");
        } else {
            bench.saved("A");
        }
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
        let state = if again {
            "ending A.cpp#1 then A.cpp#1"
        } else {
            "ending A.cpp#1"
        };
        assert_eq!(bench.state(), state);
    }
}

#[test]
fn a_look_that_was_a_save_becomes_one_of_the_same_target_but_not_the_other_way_round() {
    for save_last in [false, true] {
        let mut bench = Bench::running();
        bench.write("A", "2");
        if !save_last {
            bench.saved("A");
        }
        bench.start("A1");
        if save_last {
            bench.saved("A");
        }
        bench.settle();
        assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#1");
    }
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
    // More saves do not give it more time.
    for _ in 0..4 {
        bench.pass(SETTLE_LIMIT / 5);
        bench.saved("A");
    }
    assert_eq!(bench.state(), "running A.cpp#1");
    bench.pass(SETTLE_LIMIT / 5);
    assert_eq!(bench.state(), "running A.cpp#1?");
    // The next save has its own time, and waits for the read that hangs.
    bench.saved("A");
    bench.pass(SETTLE_LIMIT / 2);
    assert_eq!(bench.world.waiting(&source), 1);
    assert!(bench.hub.check.is_some());

    bench.start("B1");
    bench.settle();
    bench.write("B", "2");
    bench.saved("B");
    bench.settle();
    assert_eq!(bench.state(), "ending A.cpp#1?");

    // Its late answer belongs to nothing.
    bench.world.answer(&source, Some(SourceContent::Missing));
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1?");
}

#[test]
fn a_next_target_starts_after_the_limit_when_its_source_hangs() {
    let mut bench = Bench::ending();
    bench.world.stick(path(CONTEST, "B.cpp"));
    bench.saved("B");
    bench.completed(0);
    bench.pass(SETTLE_LIMIT - Duration::from_millis(1));
    assert_eq!(bench.state(), "waiting B.cpp#1");
    bench.pass(Duration::from_millis(1));
    assert_eq!(bench.state(), "running B.cpp#1?");
}

#[test]
fn a_read_for_the_baseline_alone_does_not_delay_the_next_target() {
    let mut bench = Bench::running();
    bench.start("B1");
    // Also when a save came meanwhile: there is nothing to compare it with.
    bench.saved("B");
    bench.completed(0);
    assert_eq!(bench.state(), "running B.cpp#1");
    assert!(bench.hub.check.is_some());
    bench.settle();
    assert_eq!(bench.hub.compared().unwrap().baseline, Some("1".into()));
}

/// The end of a session is decided before, after, or while the same target is asked for again. In any
/// case that is later, so it is what is debugged next, whatever is in the source.
#[test]
fn a_second_request_around_the_decided_end_is_the_next_one() {
    enum Asked {
        /// The comparison is still in progress when the end is decided.
        Before,
        /// The same, and the completion comes in the same turn.
        BeforeBoth,
        After,
    }
    for asked in [Asked::Before, Asked::BeforeBoth, Asked::After] {
        for kind in [
            EndKind::Finished,
            EndKind::RuntimeError { exit_code: 3 },
            EndKind::StoppedInEditor,
            EndKind::Unidentified,
        ] {
            for found in Found::ALL {
                let mut bench = Bench::running();
                let session = bench.last();
                session.publish("1");
                bench.poll();
                bench.finds("A", found);
                if matches!(asked, Asked::After) {
                    session.reclaim();
                    bench.poll();
                }
                bench.start("A1");
                if matches!(asked, Asked::Before) {
                    session.reclaim();
                    bench.poll();
                }
                if !matches!(asked, Asked::BeforeBoth) {
                    assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#1");
                    assert_eq!(bench.world.started(), 1);
                }
                session.complete(kind);
                bench.poll();
                assert_eq!(bench.state(), "running A.cpp#1");
                bench.settle();
                assert_eq!(bench.state(), "running A.cpp#1");
                assert_eq!(bench.world.started(), 2);
                assert!(session.ends.get() <= 1);
                assert_eq!(bench.last().ends.get(), 0);
            }
        }
    }

    // However far the comparison is, also when the same turn would answer it.
    let mut turns = 0;
    loop {
        let mut bench = Bench::running();
        bench.last().publish("1");
        bench.poll();
        bench.start("A1");
        for _ in 0..turns {
            bench.pass(SETTLE_GAP);
        }
        if bench.hub.check.is_none() {
            break;
        }
        bench.last().reclaim();
        bench.pass(SETTLE_GAP);
        assert_eq!(bench.state(), "ending A.cpp#1 then A.cpp#1", "{turns}");
        turns += 1;
    }
    assert!(turns > 1, "it takes more than one turn");

    // What was compared before the end is answered. The program was the requested one until then.
    let mut bench = Bench::running();
    bench.last().publish("1");
    bench.start("A1");
    bench.settle();
    bench.last().complete(EndKind::Finished);
    bench.poll();
    assert_eq!(bench.state(), "result A.cpp#1: Finished");

    // atc asked for the end itself: that it is decided then is nothing new.
    let mut bench = Bench::running();
    bench.last().publish("1");
    bench.hub.dismiss();
    bench.last().reclaim();
    bench.poll();
    assert_eq!(bench.state(), "ending A.cpp#1");
    bench.completed(0);
    assert_eq!(bench.state(), "nothing");
}

/// A request that takes the place of the result has the same end as any other next target.
#[test]
fn a_request_during_the_reclaim_can_be_withdrawn_like_any_other() {
    type Withdraw = fn(&mut Bench);
    let withdrawals: [(&str, Withdraw); 3] = [
        ("dismissed", |it| it.hub.dismiss()),
        ("home", |it| it.hub.leave_all()),
        ("save", |it| {
            it.settle();
            it.write("A", "2");
            it.saved("A");
            it.settle();
        }),
    ];
    for (name, withdraw) in withdrawals {
        let mut bench = Bench::reclaiming();
        bench.start("A1");
        withdraw(&mut bench);
        bench.poll();
        assert_eq!(bench.state(), "ending A.cpp#1", "{name}");
        bench.last().complete(EndKind::Finished);
        bench.settle();
        assert_eq!((bench.state().as_str(), bench.held()), ("nothing", None));
        assert_eq!(bench.world.started(), 1);
    }
}

/// A save during the reclaim is compared with what was debugged, before or after the completion.
#[test]
fn a_save_during_the_reclaim_leaves_no_result_of_another_content() {
    for settles_first in [true, false] {
        for found in Found::ALL {
            let mut bench = Bench::reclaiming();
            bench.finds("A", found);
            bench.saved("A");
            if settles_first {
                bench.settle();
            }
            bench.last().complete(EndKind::Finished);
            bench.poll();
            assert_eq!(bench.held(), None, "a normal test can run again");
            bench.settle();
            let state = match found {
                Found::Same => "result A.cpp#1: Finished",
                Found::Changed | Found::Missing => "nothing",
                Found::Unreadable => "result A.cpp#1?: Finished",
            };
            assert_eq!(bench.state(), state);
        }
    }
}

/// The session is over without [`Event::Reclaiming`] while the second request for it is compared:
/// its preparation failed, or its thread stopped unexpectedly.
fn ended_during_a_second_request(kind: EndKind) -> Bench {
    let mut bench = Bench::running();
    bench.start("A1");
    bench.last().complete(kind);
    bench.poll();
    assert!(bench.state().starts_with("result A.cpp#1"));
    assert_eq!(bench.held(), Some("abc123/A.cpp".into()));
    bench
}

#[test]
fn an_end_during_a_second_request_waits_for_the_comparison() {
    for kind in [EndKind::StartFailed, EndKind::Unidentified] {
        for found in Found::ALL {
            let mut bench = ended_during_a_second_request(kind);
            bench.finds("A", found);
            bench.saved("A");
            bench.settle();
            let state = match found {
                Found::Same => format!("result A.cpp#1: {kind:?}"),
                Found::Changed => "running A.cpp#1".into(),
                Found::Missing => "nothing".into(),
                Found::Unreadable => format!("result A.cpp#1?: {kind:?}"),
            };
            assert_eq!(bench.state(), state);
            // Released, or held for the new session. `poll` checks that as well.
            assert_eq!(bench.held().is_some(), found == Found::Changed);
        }
    }
    // Without a result there is nothing to compare a save with.
    let mut bench = Bench::running();
    bench.last().publish("1");
    bench.saved("A");
    bench.last().complete(EndKind::StoppedInEditor);
    bench.poll();
    assert_eq!(bench.state(), "nothing");
    assert!(bench.hub.check.is_none());
}

#[test]
fn whatever_follows_an_end_during_a_second_request_keeps_or_releases_the_hold() {
    let bench = || ended_during_a_second_request(EndKind::StartFailed);
    for leave in [DebugHub::dismiss, DebugHub::leave_all] {
        let mut bench = bench();
        leave(&mut bench.hub);
        bench.poll();
        assert_eq!((bench.state().as_str(), bench.held()), ("nothing", None));
    }
    let mut ended = bench();
    ended.hub.holds.retired(ended.contest.scope());
    ended.poll();
    assert_eq!(ended.state(), "result A.cpp#1: generation ended");
    assert_eq!(ended.held(), None);

    // Another source takes the hold along.
    let mut another = bench();
    another.start("B1");
    assert_eq!(another.state(), "running B.cpp#1");
    assert_eq!(another.held(), Some("abc123/B.cpp".into()));

    // The same one keeps it, starts once, and is no more compared for the earlier request.
    let again: [fn(&mut Bench); 2] = [|it| it.start("A1"), Bench::restart];
    for again in again {
        for fails in [false, true] {
            let mut bench = bench();
            bench.write("A", "2");
            if fails {
                *bench.world.start_error.borrow_mut() = Some("no thread".into());
            }
            again(&mut bench);
            bench.settle();
            assert_eq!(bench.world.start_requests.get(), 2);
            let (state, held) = if fails {
                ("result A.cpp#1: no thread", None)
            } else {
                ("running A.cpp#1", Some("abc123/A.cpp".into()))
            };
            assert_eq!((bench.state().as_str(), bench.held()), (state, held));
        }
    }
}

/// The hub of the systems without a debugger has what the Watch uses of this one.
#[test]
fn without_a_debugger_nothing_is_ever_debugged_or_held() {
    let mut hub = super::unavailable::DebugHub::default();
    let generation = RunGeneration::new(CONTEST);
    hub.holds().registered(&generation);
    let source = SourceName::fixture(&["A"], "A.cpp");
    let now = Instant::now();
    hub.source_changed(CONTEST, &task_id(CONTEST, "A"), &source, now);
    hub.leave_contest(CONTEST);
    hub.leave_all();
    hub.dismiss();
    hub.request_exit();
    hub.force_end();
    hub.poll(now);
    assert!(!hub.is_active());
    assert!(hub.target().is_none());
    assert_eq!(hub.holds().held(), None);
    assert!(hub.holds().is_registered(generation.scope()));
}
