//! The hub with a real run worker: the normal tests run at once, whatever is debugged.

use super::*;
use crate::commands::controlled_runs::{ControlledRun, ControlledRuns, Operation};
use crate::model::{Contest, Problem};
use crate::tui::message::{RunRequest, RunWorkerCommand};

struct Runs {
    world: Rc<StandIn>,
    hub: DebugHub,
    now: Instant,
    runs: ControlledRuns,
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
    fn running() -> Self {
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

    fn source(problem: &str) -> SourceName {
        SourceName::fixture(&[problem], &format!("{problem}.cpp"))
    }

    /// Asks for the normal test, as a save and `r` do.
    fn request(&self, problem: &str) -> RunRequest {
        let task = task_id(CONTEST, problem);
        let source = Self::source(problem);
        let request = (self.generation).samples_request(&task, source, false, Instant::now());
        let command = RunWorkerCommand::Run(request.clone());
        self.runs.sender().send(command).unwrap();
        self.runs.settle();
        request
    }

    fn operate(&self, operation: Operation, problem: &str) -> RunRequest {
        let task = task_id(CONTEST, problem);
        let source = Self::source(problem);
        let revision = self.generation.source_gate(&task).select_source(&source);
        let request = operation.issue(&self.generation, &task, &source, revision);
        let command = RunWorkerCommand::Run(request.clone());
        self.runs.sender().send(command).unwrap();
        self.runs.settle();
        request
    }

    /// The Watch noticed a save: it asks for the normal test, which runs at once, and tells the hub.
    #[track_caller]
    fn noticed(&mut self, problem: &str) {
        let request = self.request(problem);
        self.runs_only(&request);
        let source = Self::source(problem);
        let task = task_id(CONTEST, problem);
        self.hub.source_changed(CONTEST, &task, &source, self.now);
        self.poll();
    }

    #[track_caller]
    fn save(&mut self, problem: &str, content: &str) {
        self.write(problem, content);
        self.noticed(problem);
    }

    fn poll(&mut self) {
        self.hub.poll(self.now);
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.now += SETTLE_GAP;
            self.poll();
        }
    }

    fn complete(&mut self, kind: EndKind) {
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
    fn assert_state(&self, state: &str) {
        assert_eq!(self.hub.describe().replace("abc123/", ""), state);
    }

    /// The next normal test is `request`, and nothing follows it.
    #[track_caller]
    fn runs_only(&self, request: &RunRequest) {
        let run = self.runs.next();
        assert_eq!(run.request, *request);
        run.finish();
        self.runs.assert_none_started();
    }

    #[track_caller]
    fn stop(self) {
        self.runs.assert_none_started();
        self.world.finish();
        self.runs.stop();
    }
}

type RunsColumn = (&'static str, fn() -> Runs);

/// Everything that can be the matter with the session of A, or with what is left of it.
const SESSIONS: [RunsColumn; 7] = [
    ("running A.cpp#1", || {
        let mut bench = Runs::new();
        bench.start("A1");
        bench
    }),
    ("running A.cpp#1", || {
        let mut bench = Runs::running();
        let generation = ExecutionGeneration::FIRST;
        bench.world.last().publish("1");
        for event in [
            Event::Claimed,
            Event::Launching { generation },
            Event::Started { generation, pid: 1 },
        ] {
            bench.world.last().add(event);
        }
        bench.poll();
        bench
    }),
    ("reclaiming A.cpp#1", || {
        let mut bench = Runs::running();
        bench.world.last().publish("1");
        bench.world.last().reclaim();
        bench.poll();
        bench
    }),
    ("ending A.cpp#1", || {
        let mut bench = Runs::running();
        bench.hub.dismiss();
        bench
    }),
    ("ending A.cpp#1 then A.cpp#1", || {
        let mut bench = Runs::running();
        bench.restart();
        bench.settle();
        bench
    }),
    ("stopped A.cpp#1", || {
        let mut bench = Runs::running();
        bench.world.last().publish("1");
        bench.world.last().add(Event::StoppedInEditor);
        bench.poll();
        bench
    }),
    ("nothing", || {
        let mut bench = Runs::running();
        let reclaim = unconfirmed(Some("left"));
        (bench.world.last()).complete_with(EndKind::StoppedInEditor, reclaim);
        bench.poll();
        assert!(bench.hub.has_warnings());
        bench
    }),
];

#[test]
fn a_save_and_a_rerun_run_at_once_whatever_the_session_does() {
    for (state, column) in SESSIONS {
        let mut bench = column();
        bench.assert_state(state);
        bench.noticed("A");
        bench.runs_only(&bench.request("A"));
        bench.noticed("B");
        bench.settle();
        bench.assert_state(state);

        // Saves that come faster than their tests: the last one counts.
        let older = [(); 2].map(|()| {
            let request = bench.request("A");
            let run = bench.runs.next();
            assert_eq!(run.request, request);
            run
        });
        let latest = bench.request("A");
        assert!(older.iter().all(ControlledRun::is_cancelled));
        bench.runs_only(&latest);
        bench.poll();
        bench.assert_state(state);
        bench.stop();
    }
}

/// What a normal test of A, of a save that was detected before `operation`, does to that, and what
/// that does to one that runs.
fn order(bench: &Runs, operation: Operation, on: &str) -> Vec<String> {
    let mut log = Vec::new();
    let detected_at = Instant::now();
    bench.operate(operation, on);
    let active = bench.runs.next();
    let task = task_id(CONTEST, "A");
    let test = (bench.generation).samples_request(&task, Runs::source("A"), false, detected_at);
    let command = RunWorkerCommand::Run(test.clone());
    bench.runs.sender().send(command).unwrap();
    bench.runs.settle();
    log.push(format!("cancelled: {}", active.is_cancelled()));
    if !active.is_cancelled() {
        active.finish();
    }
    bench.runs_only(&test);

    bench.request("A");
    let active = bench.runs.next();
    let operation = bench.operate(operation, on);
    log.push(format!("cancelled: {}", active.is_cancelled()));
    let run = bench.runs.next();
    assert_eq!(run.request, operation);
    run.finish();
    bench.runs.settle();
    // The test of another problem comes again.
    if on != "A" {
        bench.runs.next().finish();
        log.push("again".into());
    }
    bench.runs.assert_none_started();
    log
}

#[test]
fn stress_and_user_inputs_are_ordered_and_cancelled_as_without_debugging() {
    std::thread::scope(|scope| {
        for (operation, on) in Operation::ALL.map(|it| [(it, "A"), (it, "B")]).concat() {
            scope.spawn(move || {
                let bench = Runs::new();
                let usual = order(&bench, operation, on);
                bench.stop();
                for (state, column) in SESSIONS {
                    let bench = column();
                    let order = order(&bench, operation, on);
                    assert_eq!(order, usual, "{operation:?} on {on}: {state}");
                    bench.stop();
                }
            });
        }
    });
}

/// The finding L-1 of the plan of B1.
#[test]
fn saves_of_the_same_content_go_on_debugging() {
    let mut bench = Runs::running();
    bench.world.last().publish("1");
    for _ in 0..4 {
        bench.save("A", "1");
        bench.settle();
    }
    bench.save("B", "2");
    bench.assert_state("running A.cpp#1");
    bench.complete(EndKind::Finished);
    bench.assert_state("result A.cpp#1: Finished");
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
    bench.save("A", "2");
    bench.world.last().publish("2");
    bench.settle();
    bench.assert_state("running A.cpp#1");
    bench.complete(EndKind::Finished);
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
        bench.save("B", "2");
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
    for noticed_before_the_end in [true, false] {
        let mut bench = Runs::running();
        bench.restart();
        bench.settle();
        bench.write("A", "2");
        if noticed_before_the_end {
            bench.noticed("A");
        }
        bench.complete(EndKind::EndedByCaller);
        if noticed_before_the_end {
            bench.assert_state("waiting A.cpp#1");
            bench.settle();
        } else {
            bench.assert_state("running A.cpp#1");
            bench.noticed("A");
            bench.settle();
            bench.assert_state("ending A.cpp#1");
            bench.complete(EndKind::EndedByCaller);
        }
        bench.assert_state("nothing");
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
        bench.noticed("A");
        bench.world.last().publish("2");
        bench.settle();
        bench.assert_state("running A.cpp#1");
        bench.complete(EndKind::Finished);
        bench.stop();
    }
}

/// Of the ended generation nothing runs any more, whenever the session is over. The saves of the new
/// one do not wait for that.
#[test]
fn after_a_reload_only_the_new_generation_runs_and_at_once() {
    for home in [true, false] {
        for completes_before_the_poll in [true, false] {
            let mut bench = Runs::running();
            // One runs when the generation ends, and another one waits to come again.
            bench.request("A");
            let preempted = bench.runs.next();
            let old = bench.request("B");
            assert!(preempted.is_cancelled());
            let running = bench.runs.next();
            assert_eq!(running.request, old);
            if completes_before_the_poll {
                bench.world.last().complete(EndKind::EndedByCaller);
            }
            bench.reload(home);
            assert!(running.is_cancelled());
            bench.runs.assert_none_started();

            bench.runs_only(&bench.request("A"));
            bench.poll();
            if !completes_before_the_poll {
                bench.assert_state("ending A.cpp#1");
                bench.runs_only(&bench.request("A"));
                bench.complete(EndKind::EndedByCaller);
            }
            bench.assert_state("nothing");
            bench.stop();
        }
    }
}
