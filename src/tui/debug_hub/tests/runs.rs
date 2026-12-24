//! The hub with a real run worker: which normal tests run, and when.

use super::*;
use crate::commands::controlled_runs::ControlledRuns;
use crate::model::{Contest, Problem};
use crate::tui::message::{RunRequest, RunWorkerCommand};

pub(super) struct Runs {
    pub(super) world: Rc<StandIn>,
    hub: DebugHub,
    now: Instant,
    pub(super) runs: ControlledRuns,
    contest: Contest,
    generation: RunGeneration,
}

impl Runs {
    /// Every source has the content `1`, and nothing is debugged.
    fn new() -> Self {
        let runs = ControlledRuns::start();
        let (world, hub) = StandIn::with_holds(runs.debug_holds());
        let contest = Contest {
            contest_id: CONTEST.into(),
            problems: ["A", "B"]
                .map(|index| Problem {
                    index: index.into(),
                    title: index.into(),
                    task_id: task_id(CONTEST, index),
                    url: String::new(),
                    sample_count: 3,
                })
                .into(),
        };
        for source in ["A.cpp", "B.cpp"] {
            world.write(path(CONTEST, source), "1");
        }
        let (generation, _) = runs.register(&contest);
        Self {
            world,
            hub,
            now: Instant::now(),
            runs,
            contest,
            generation,
        }
    }

    /// A is debugged. Its baseline is `1`.
    pub(super) fn running() -> Self {
        let mut bench = Self::new();
        bench.start("A1");
        bench.settle();
        bench
    }

    #[track_caller]
    fn start(&mut self, name: &str) {
        let target = Bench::target_in(&self.generation, name);
        self.hub.start(target, self.now).unwrap();
        self.poll();
    }

    #[track_caller]
    fn restart(&mut self) {
        let target = self.hub.target().unwrap().clone();
        self.hub.restart(target, self.now).unwrap();
    }

    fn write(&self, problem: &str, content: &str) {
        self.world
            .write(path(CONTEST, &format!("{problem}.cpp")), content);
    }

    /// The Watch noticed a save: it asks for the normal test, and tells the hub.
    pub(super) fn noticed(&mut self, problem: &str) -> RunRequest {
        let source = SourceName::fixture(&[problem], &format!("{problem}.cpp"));
        let task = task_id(CONTEST, problem);
        let request =
            (self.generation).samples_request(&task, source.clone(), false, Instant::now());
        let command = RunWorkerCommand::Run(request.clone());
        self.runs.sender().send(command).unwrap();
        self.runs.settle();
        self.hub.source_changed(CONTEST, &task, &source, self.now);
        self.poll();
        request
    }

    fn save(&mut self, problem: &str, content: &str) -> RunRequest {
        self.write(problem, content);
        self.noticed(problem)
    }

    pub(super) fn poll(&mut self) {
        self.hub.poll(self.now);
    }

    pub(super) fn settle(&mut self) {
        for _ in 0..3 {
            self.now += SETTLE_GAP;
            self.poll();
        }
    }

    pub(super) fn complete(&mut self, kind: EndKind) {
        self.world.last().complete(kind);
        self.poll();
    }

    /// The contest is reloaded, in the order that a Refresh and Workspace Home keep.
    fn reload(&mut self, home: bool) {
        if home {
            self.hub.leave_all();
        } else {
            self.hub.leave_contest(CONTEST);
        }
        self.runs.invalidate(self.generation.scope());
        (self.generation, _) = self.runs.register(&self.contest);
    }

    #[track_caller]
    pub(super) fn assert_state(&self, state: &str) {
        assert_eq!(self.hub.describe().replace("abc123/", ""), state);
    }

    /// The next normal test is `request`, and nothing follows it.
    #[track_caller]
    pub(super) fn runs_only(&self, request: &RunRequest) {
        let run = self.runs.next();
        assert_eq!(run.request, *request);
        run.finish();
        self.runs.assert_none_started();
    }

    #[track_caller]
    pub(super) fn stop(self) {
        self.runs.assert_none_started();
        self.world.finish();
        self.runs.stop();
    }
}

/// The finding L-1 of the plan.
#[test]
fn saves_of_the_same_content_go_on_debugging_and_run_one_test_afterwards() {
    let mut bench = Runs::running();
    bench.world.last().publish("1");
    let mut latest = bench.save("A", "1");
    for _ in 0..3 {
        bench.settle();
        latest = bench.save("A", "1");
    }
    bench.settle();
    bench.assert_state("running A.cpp#1");
    // Another problem is not held.
    let other = bench.save("B", "2");
    bench.runs_only(&other);
    bench.complete(EndKind::Finished);
    bench.assert_state("result A.cpp#1: Finished");
    bench.runs_only(&latest);
    bench.stop();
}

/// The finding M-1: the save before the start is noticed after it.
#[test]
fn a_late_notice_of_a_save_before_the_start_goes_on_debugging() {
    let mut bench = Runs::new();
    bench.write("A", "2");
    bench.start("A1");
    bench.settle();
    bench.noticed("A");
    bench.settle();
    let latest = bench.save("A", "2");
    bench.world.last().publish("2");
    bench.settle();
    bench.assert_state("running A.cpp#1");
    bench.runs.assert_none_started();
    bench.complete(EndKind::Finished);
    bench.runs_only(&latest);
    bench.stop();
}

/// The finding R-1: two saves, of which the second changes the content, come as one notice.
#[test]
fn a_notice_for_saves_before_and_after_a_request_never_loses_the_changed_one() {
    for read_before_the_change in [true, false] {
        let mut bench = Runs::running();
        bench.start("B1");
        if read_before_the_change {
            bench.settle();
        }
        bench.write("B", "2");
        let test = bench.noticed("B");
        // The source of the next target is not held before the end of the present session.
        bench.runs_only(&test);
        bench.settle();
        let state = if read_before_the_change {
            "ending A.cpp#1"
        } else {
            "ending A.cpp#1 then B.cpp#1"
        };
        bench.assert_state(state);
        bench.complete(EndKind::EndedByCaller);
        bench.stop();
    }
}

/// The finding R-2: the session ends while the source of the next target is compared.
#[test]
fn a_change_after_a_request_is_never_debugged_as_the_requested_content() {
    // The same source, so that its test is held all the time.
    for noticed_before_the_end in [true, false] {
        let mut bench = Runs::running();
        bench.restart();
        bench.settle();
        bench.write("A", "2");
        let mut test = noticed_before_the_end.then(|| bench.noticed("A"));
        bench.complete(EndKind::EndedByCaller);
        if noticed_before_the_end {
            bench.assert_state("waiting A.cpp#1");
            bench.runs.assert_none_started();
            bench.settle();
        } else {
            bench.assert_state("running A.cpp#1");
            test = Some(bench.noticed("A"));
            bench.settle();
            bench.assert_state("ending A.cpp#1");
            bench.runs.assert_none_started();
            bench.complete(EndKind::EndedByCaller);
        }
        bench.assert_state("nothing");
        bench.runs_only(&test.unwrap());
        bench.stop();
    }
}

/// The finding R-3: a save, the same target again at once, and the notice after or before it.
#[test]
fn a_save_right_before_the_same_target_is_debugged_whenever_it_is_noticed() {
    for noticed_first in [true, false] {
        let mut bench = Runs::running();
        bench.write("A", "2");
        if noticed_first {
            bench.noticed("A");
        }
        bench.start("A1");
        bench.settle();
        bench.assert_state("ending A.cpp#1 then A.cpp#1");
        bench.complete(EndKind::EndedByCaller);
        bench.assert_state("running A.cpp#1");
        let latest = bench.noticed("A");
        bench.world.last().publish("2");
        bench.settle();
        bench.assert_state("running A.cpp#1");
        bench.runs.assert_none_started();
        bench.complete(EndKind::Finished);
        bench.runs_only(&latest);
        bench.stop();
    }
}

#[test]
fn a_program_of_a_content_that_was_changed_back_ends_for_the_latest_test() {
    let mut bench = Runs::running();
    bench.save("A", "2");
    let latest = bench.save("A", "1");
    bench.world.last().publish("2");
    bench.poll();
    bench.assert_state("ending A.cpp#1");
    bench.runs.assert_none_started();
    bench.complete(EndKind::EndedByCaller);
    bench.runs_only(&latest);
    bench.stop();
}

#[test]
fn no_test_runs_between_two_sessions_of_one_source() {
    enum Then {
        Starts,
        Dismissed,
        Fails,
    }
    for then in [Then::Starts, Then::Dismissed, Then::Fails] {
        let mut bench = Runs::running();
        let latest = bench.save("A", "1");
        bench.settle();
        bench.restart();
        bench.poll();
        match then {
            Then::Starts => {}
            Then::Dismissed => bench.hub.dismiss(),
            Then::Fails => *bench.world.start_error.borrow_mut() = Some("no thread".into()),
        }
        bench.runs.assert_none_started();
        bench.complete(EndKind::EndedByCaller);
        if matches!(then, Then::Starts) {
            bench.assert_state("running A.cpp#1");
            bench.runs.assert_none_started();
            bench.complete(EndKind::Finished);
        }
        bench.runs_only(&latest);
        bench.stop();
    }
}

#[test]
fn no_test_runs_before_the_comparison_that_can_start_the_same_target_again() {
    for kind in [EndKind::StartFailed, EndKind::Unidentified] {
        // The session is over without a reclaim while the second request is compared.
        let ended = || {
            let mut bench = Runs::running();
            let latest = bench.save("A", "2");
            bench.start("A1");
            bench.complete(kind);
            bench.runs.assert_none_started();
            (bench, latest)
        };
        let (mut bench, latest) = ended();
        bench.settle();
        bench.assert_state("running A.cpp#1");
        bench.runs.assert_none_started();
        bench.complete(EndKind::Finished);
        bench.runs_only(&latest);
        bench.stop();

        // Another source meanwhile leaves nothing of the first hold.
        let (mut bench, latest) = ended();
        bench.start("B1");
        bench.runs_only(&latest);
        let held = bench.save("B", "1");
        bench.runs.assert_none_started();
        bench.complete(EndKind::Finished);
        bench.runs_only(&held);
        bench.stop();
    }
}

/// The program ended, or was stopped in the editor, and the same target is asked for again before
/// that is over: its source stays held from one session to the next.
#[test]
fn no_test_runs_between_a_reclaim_and_the_same_target_again() {
    for kind in [EndKind::Finished, EndKind::StoppedInEditor] {
        for asked_first in [true, false] {
            for content in ["1", "2"] {
                let mut bench = Runs::running();
                let session = bench.world.last();
                session.publish("1");
                bench.poll();
                if !asked_first {
                    session.reclaim();
                    bench.poll();
                }
                bench.save("A", content);
                bench.start("A1");
                if asked_first {
                    session.reclaim();
                    bench.poll();
                }
                bench.assert_state("ending A.cpp#1 then A.cpp#1");
                // The late notice of the same save does not withdraw the request.
                bench.settle();
                let latest = bench.noticed("A");
                bench.settle();
                bench.assert_state("ending A.cpp#1 then A.cpp#1");
                bench.runs.assert_none_started();
                bench.complete(kind);
                bench.assert_state("running A.cpp#1");
                bench.world.last().publish(content);
                bench.settle();
                bench.assert_state("running A.cpp#1");
                bench.runs.assert_none_started();
                bench.complete(EndKind::Finished);
                bench.runs_only(&latest);
                bench.stop();
            }
        }
    }
}

/// The new generation is held before anyone tells the hub about it, and of the ended one nothing
/// runs any more, whenever the session is over.
#[test]
fn an_end_around_a_reload_runs_only_the_latest_save_of_the_new_generation() {
    for home in [true, false] {
        for completes_before_the_poll in [true, false] {
            let mut bench = Runs::running();
            bench.save("A", "1");
            if completes_before_the_poll {
                bench.world.last().complete(EndKind::EndedByCaller);
            }
            bench.reload(home);
            // Before the next poll, as by the thread of the watcher.
            let source = SourceName::fixture(&["A"], "A.cpp");
            let task = task_id(CONTEST, "A");
            let requests = [0; 2].map(|_| {
                let request = (bench.generation).samples_request(
                    &task,
                    source.clone(),
                    false,
                    Instant::now(),
                );
                let command = RunWorkerCommand::Run(request.clone());
                bench.runs.sender().send(command).unwrap();
                request
            });
            bench.runs.assert_none_started();
            bench.poll();
            if !completes_before_the_poll {
                bench.assert_state("ending A.cpp#1");
                bench.runs.assert_none_started();
                bench.complete(EndKind::EndedByCaller);
            }
            bench.assert_state("nothing");
            bench.runs_only(&requests[1]);
            bench.stop();
        }
    }
}
