//! The worker while the normal tests of a source are held, with the displayed results.

use super::*;
use crate::commands::controlled_runs::{ControlledRuns, Operation};
use crate::model::Contest;
use crate::source_name::SourceName;
use crate::tui::app::{
    PersistedUserInputState, RunPhase, StressPhase, UserInputSelection, UserInputState, WatchApp,
};
use crate::tui::message::{RunHoldGuard, UserInputRunStatus};

const D: usize = 0;
const E: usize = 1;
const F: usize = 2;
const LABELS: [&str; 3] = ["D", "E", "F"];
/// Of the only selection of each source, made before the view opens.
const SOURCE_REVISION: u64 = 1;

struct Bench {
    runs: ControlledRuns,
    contest: Contest,
    generation: RunGeneration,
    results: RunResults,
    app: WatchApp,
    messages: Receiver<Message>,
}

impl Bench {
    fn new() -> Self {
        let contest = Contest {
            contest_id: "abc123".into(),
            problems: LABELS
                .map(|index| Problem {
                    index: index.into(),
                    title: index.into(),
                    task_id: format!("abc123_{index}"),
                    url: String::new(),
                    sample_count: 1,
                })
                .into(),
        };
        let runs = ControlledRuns::start();
        let (generation, results) = runs.register(&contest);
        let (app, messages) = Self::view(&contest, &generation, &results);
        Self {
            runs,
            contest,
            generation,
            results,
            app,
            messages,
        }
    }

    fn view(
        contest: &Contest,
        generation: &RunGeneration,
        results: &RunResults,
    ) -> (WatchApp, Receiver<Message>) {
        for problem in [D, E, F] {
            let revision = generation
                .source_gate(&Self::task(problem))
                .select_source(&Self::source(problem));
            assert_eq!(revision, SOURCE_REVISION);
        }
        let (tx, messages) = mpsc::channel();
        let input = || {
            UserInputState::loaded(vec![PersistedUserInputState {
                id: Operation::INPUT_ID,
                content: Operation::INPUT.into(),
            }])
        };
        let mut app = WatchApp::new_with_run_generation(
            contest,
            generation.clone(),
            vec![1; LABELS.len()],
            vec![None; LABELS.len()],
            LABELS.map(|_| input()).into(),
        )
        .unwrap();
        app.attach_run_view(results.attach(tx).unwrap()).unwrap();
        (app, messages)
    }

    fn task(problem: usize) -> String {
        format!("abc123_{}", LABELS[problem])
    }

    fn source(problem: usize) -> SourceName {
        SourceName::primary_fixture(LABELS[problem], Language::Cpp)
    }

    fn target(&self, problem: usize) -> RunTarget {
        self.generation.scope().target(&Self::task(problem))
    }

    #[track_caller]
    fn hold(&self, problem: usize) -> RunHoldGuard {
        self.generation
            .hold_samples(&self.target(problem), &Self::source(problem))
            .expect("a hold is in progress")
    }

    /// Issued like a save detected at `detected_at`, and not sent yet.
    fn saved(&self, problem: usize, detected_at: Instant) -> RunRequest {
        self.generation.samples_request(
            &Self::task(problem),
            Self::source(problem),
            false,
            detected_at,
        )
    }

    fn send(&self, request: &RunRequest) {
        send_run(&self.runs.sender(), request.clone());
        self.runs.settle();
    }

    /// A save detected now, or `r`.
    fn test(&self, problem: usize) -> RunRequest {
        let request = self.saved(problem, Instant::now());
        self.send(&request);
        request
    }

    fn operate(&self, operation: Operation, problem: usize) -> RunRequest {
        let request = operation.issue(
            &self.generation,
            &Self::task(problem),
            &Self::source(problem),
            SOURCE_REVISION,
        );
        self.send(&request);
        request
    }

    /// Whether the display of `operation` on `problem` says that it was cancelled.
    fn shows_cancelled(&mut self, operation: Operation, problem: usize) -> bool {
        self.app.apply_execution_updates();
        let state = &self.app.problems()[problem];
        match operation {
            Operation::Stress => match state.stress.phase {
                StressPhase::Cancelled => true,
                StressPhase::Queued => false,
                phase => panic!("unexpected {phase:?}"),
            },
            Operation::UserInput => {
                let inputs = state.user_inputs.ready().unwrap();
                match inputs
                    .last_run(UserInputSelection::Persisted(Operation::INPUT_ID))
                    .unwrap()
                    .status
                {
                    UserInputRunStatus::Cancelled => true,
                    UserInputRunStatus::Queued => false,
                    status => panic!("unexpected {status:?}"),
                }
            }
        }
    }

    fn test_phase(&mut self, problem: usize) -> RunPhase {
        self.app.apply_execution_updates();
        self.app.problems()[problem].run.phase
    }

    /// The next attempt is `request`. Ends it, and settles the worker.
    #[track_caller]
    fn run_through(&self, request: &RunRequest) {
        let run = self.runs.next();
        assert_eq!(run.request, *request);
        assert!(!run.is_cancelled());
        run.finish();
    }

    #[track_caller]
    fn stop(self) {
        self.runs.assert_none_started();
        self.runs.stop();
    }
}

#[test]
fn a_release_leaves_an_operation_started_meanwhile_and_then_runs_the_latest_test_once() {
    for operation in Operation::ALL {
        let mut bench = Bench::new();
        let hold = bench.hold(D);
        bench.test(D);
        let latest = bench.test(D);
        bench.runs.assert_none_started();
        assert_eq!(bench.test_phase(D), RunPhase::Queued);
        let request = bench.operate(operation, E);
        let run = bench.runs.next();
        assert_eq!(run.request, request);
        hold.release();
        bench.runs.assert_none_started();
        assert!(!run.is_cancelled());
        assert!(!bench.shows_cancelled(operation, E));
        run.finish();
        bench.run_through(&latest);
        bench.stop();
    }
}

#[test]
fn a_save_detected_before_an_operation_and_admitted_after_it_does_not_cancel_it() {
    for operation in Operation::ALL {
        // While the source is held, and after the hold ended without any request.
        for released_first in [false, true] {
            let mut bench = Bench::new();
            let mut hold = Some(bench.hold(D));
            let detected_at = Instant::now();
            bench.operate(operation, E);
            let run = bench.runs.next();
            if released_first {
                hold.take().unwrap().release();
            }
            let save = bench.saved(D, detected_at);
            bench.send(&save);
            assert!(!run.is_cancelled());
            assert!(!bench.shows_cancelled(operation, E));
            assert_eq!(bench.test_phase(D), RunPhase::Queued);
            run.finish();
            if let Some(hold) = hold {
                bench.runs.assert_none_started();
                hold.release();
            }
            bench.run_through(&save);
            bench.stop();
        }
    }
}

#[test]
fn an_older_operation_is_cancelled_and_displayed_so() {
    for operation in Operation::ALL {
        let mut bench = Bench::new();
        bench.operate(operation, E);
        let run = bench.runs.next();
        let hold = bench.hold(D);
        let save = bench.test(D);
        assert!(run.is_cancelled());
        assert!(bench.shows_cancelled(operation, E));
        bench.runs.assert_none_started();
        hold.release();
        bench.run_through(&save);
        bench.stop();
    }
}

#[test]
fn saving_again_or_running_again_cancels_the_operation_when_it_is_admitted() {
    for operation in Operation::ALL {
        let mut bench = Bench::new();
        let hold = bench.hold(D);
        bench.test(D);
        bench.operate(operation, E);
        let run = bench.runs.next();
        let latest = bench.test(D);
        assert!(run.is_cancelled());
        assert!(bench.shows_cancelled(operation, E));
        bench.runs.assert_none_started();
        // The release itself cancels nothing.
        let later = bench.operate(operation, F);
        let run = bench.runs.next();
        assert_eq!(run.request, later);
        hold.release();
        bench.runs.settle();
        assert!(!run.is_cancelled());
        run.finish();
        bench.run_through(&latest);
        bench.stop();
    }
}

#[test]
fn an_operation_on_the_held_problem_starts_at_once_and_replaces_its_test() {
    for operation in Operation::ALL {
        let bench = Bench::new();
        let hold = bench.hold(D);
        bench.test(D);
        let request = bench.operate(operation, D);
        let run = bench.runs.next();
        assert_eq!(run.request, request);
        hold.release();
        bench.runs.settle();
        assert!(!run.is_cancelled());
        run.finish();
        bench.stop();
    }
}

#[test]
fn an_operation_on_the_held_problem_preempts_and_requeues_the_test_of_another_problem() {
    for operation in Operation::ALL {
        let bench = Bench::new();
        let other = bench.test(E);
        let preempted = bench.runs.next();
        let _hold = bench.hold(D);
        bench.test(D);
        assert!(!preempted.is_cancelled());
        let request = bench.operate(operation, D);
        assert!(preempted.is_cancelled());
        bench.run_through(&request);
        bench.run_through(&other);
        bench.stop();
    }
}

#[test]
fn tests_of_other_problems_start_and_finish_during_a_hold() {
    let bench = Bench::new();
    let hold = bench.hold(D);
    let held = bench.test(D);
    for problem in [E, F, E] {
        let request = bench.test(problem);
        bench.run_through(&request);
    }
    bench.runs.assert_none_started();
    hold.release();
    bench.run_through(&held);
    bench.stop();
}

#[test]
fn a_test_that_already_runs_is_not_stopped_and_a_requeued_one_waits() {
    let bench = Bench::new();
    let running = bench.test(D);
    let run = bench.runs.next();
    let hold = bench.hold(D);
    bench.runs.settle();
    assert!(!run.is_cancelled());
    let other = bench.test(E);
    assert!(run.is_cancelled(), "as without a hold");
    bench.run_through(&other);
    bench.runs.assert_none_started();
    hold.release();
    bench.run_through(&running);
    bench.stop();
}

#[test]
fn a_test_issued_before_the_hold_and_admitted_during_it_stops_nothing_and_waits() {
    let bench = Bench::new();
    let issued = bench.saved(D, Instant::now());
    bench.test(E);
    let run = bench.runs.next();
    let hold = bench.hold(D);
    bench.send(&issued);
    assert!(!run.is_cancelled());
    run.finish();
    bench.runs.assert_none_started();
    hold.release();
    bench.run_through(&issued);
    bench.stop();
}

#[test]
fn removed_and_recreated_sources_leave_only_the_new_test_waiting() {
    let bench = Bench::new();
    let hold = bench.hold(D);
    let removed = bench.test(D);
    let remove = || {
        let (target, source) = (bench.target(D), Bench::source(D));
        bench
            .results
            .source_removed(&bench.generation, &target, &source);
        let command = RunWorkerCommand::SourceRemoved {
            target,
            source,
            retired_before: None,
        };
        bench.runs.sender().send(command).unwrap();
        bench.runs.settle();
    };
    remove();
    assert!(removed.source_lifetime.is_retired());
    let recreated = bench.test(D);
    bench.runs.assert_none_started();
    hold.release();
    bench.run_through(&recreated);

    let hold = bench.hold(D);
    bench.test(D);
    remove();
    hold.release();
    bench.runs.assert_none_started();
    bench.stop();
}

#[test]
fn an_ended_generation_discards_the_test_and_its_hold() {
    for released in [true, false] {
        let mut bench = Bench::new();
        let hold = bench.hold(D);
        bench.test(D);
        bench.runs.invalidate(bench.generation.scope());
        if released {
            hold.release();
        } else {
            drop(hold);
        }
        bench.runs.assert_none_started();

        // The next generation of the contest has no hold, also if the old one still had it.
        let old = bench.generation.clone();
        let _old_hold = old
            .hold_samples(&bench.target(D), &Bench::source(D))
            .unwrap();
        (bench.generation, bench.results) = bench.runs.register(&bench.contest);
        (bench.app, bench.messages) =
            Bench::view(&bench.contest, &bench.generation, &bench.results);
        let fresh = bench.test(D);
        bench.run_through(&fresh);
        bench.stop();
    }
}

#[test]
fn a_stop_during_a_hold_ends_the_worker_without_starting_the_test() {
    let bench = Bench::new();
    let hold = bench.hold(D);
    bench.test(D);
    bench.runs.stop();
    hold.release();
}

#[test]
fn a_guard_dropped_without_a_release_discards_its_tests_and_cancels_nothing() {
    let mut bench = Bench::new();
    let hold = bench.hold(D);
    bench.test(D);
    let not_admitted = bench.saved(D, Instant::now());
    bench.operate(Operation::Stress, E);
    let run = bench.runs.next();
    drop(hold);
    bench.runs.settle();
    assert_eq!(bench.test_phase(D), RunPhase::Cancelled);
    bench.messages.try_iter().for_each(drop);
    bench.send(&not_admitted);
    assert!(bench.messages.try_iter().any(|message| matches!(
        message,
        Message::RunRejected { run_id, error: None, .. } if run_id == not_admitted.run_id
    )));
    assert!(!run.is_cancelled());
    assert!(!bench.shows_cancelled(Operation::Stress, E));
    run.finish();
    bench.runs.assert_none_started();
    // Nothing is left of the hold.
    let next = bench.test(D);
    bench.run_through(&next);
    bench.stop();
}

#[test]
fn consecutive_holds_abandon_only_their_own_tests() {
    // Released, then abandoned: the test of the first hold stays valid.
    let bench = Bench::new();
    let first = bench.hold(D);
    let kept = bench.test(D);
    bench.operate(Operation::Stress, E);
    let run = bench.runs.next();
    first.release();
    let second = bench.hold(D);
    drop(second);
    run.finish();
    bench.run_through(&kept);

    // Abandoned, then released: the test of the first hold does not come back.
    let first = bench.hold(D);
    bench.test(D);
    let not_admitted = bench.saved(D, Instant::now());
    drop(first);
    let second = bench.hold(D);
    bench.send(&not_admitted);
    second.release();
    bench.runs.assert_none_started();

    // Issued in the first hold, admitted in the second one: it waits for that as well.
    let first = bench.hold(D);
    let save = bench.saved(D, Instant::now());
    first.release();
    let second = bench.hold(D);
    bench.send(&save);
    bench.runs.assert_none_started();
    second.release();
    bench.run_through(&save);
    bench.stop();
}

/// The holds of a debug session, which last through the generations of a contest.
mod debug_holds {
    use super::*;

    impl Bench {
        /// Registers the next generation of the contest, as a Refresh or Workspace Home does
        /// after it ended the last one.
        fn register_next(&mut self) {
            (self.generation, self.results) = self.runs.register(&self.contest);
            (self.app, self.messages) = Self::view(&self.contest, &self.generation, &self.results);
        }

        #[track_caller]
        fn debug(&self, problem: usize) {
            assert!(
                self.runs
                    .debug_holds()
                    .hold_only(&self.target(problem), &Self::source(problem))
            );
        }

        fn is_held(&self, problem: usize) -> bool {
            self.saved(problem, Instant::now()).is_held()
        }
    }

    #[test]
    fn a_new_generation_is_held_from_its_registration_and_runs_only_the_latest_save() {
        for renewals in [1, 3] {
            let mut bench = Bench::new();
            let holds = bench.runs.debug_holds();
            bench.debug(D);
            for _ in 0..renewals {
                bench.test(D);
                bench.runs.invalidate(bench.generation.scope());
                bench.register_next();
                assert!(bench.is_held(D) && !bench.is_held(E));
            }
            bench.test(D);
            let latest = bench.test(D);
            let other = bench.test(E);
            bench.run_through(&other);
            bench.runs.assert_none_started();
            holds.release();
            bench.run_through(&latest);
            bench.runs.assert_none_started();
            // Nothing is left of the hold.
            bench.runs.invalidate(bench.generation.scope());
            bench.register_next();
            let next = bench.test(D);
            bench.run_through(&next);
            bench.stop();
        }
    }

    #[test]
    fn a_release_after_the_generation_ended_starts_nothing() {
        let bench = Bench::new();
        let holds = bench.runs.debug_holds();
        bench.debug(D);
        bench.test(D);
        bench.runs.invalidate(bench.generation.scope());
        assert!(!holds.is_registered(bench.generation.scope()));
        assert!(bench.is_held(D), "a hold ends only with the release");
        holds.release();
        assert!(!bench.is_held(D));
        bench.runs.assert_none_started();
        bench.stop();
    }

    #[test]
    fn a_hold_begins_only_for_a_generation_that_accepts_runs() {
        let mut bench = Bench::new();
        let holds = bench.runs.debug_holds();
        assert!(holds.is_registered(bench.generation.scope()));
        let ended = bench.target(D);
        bench.runs.invalidate(bench.generation.scope());
        assert!(!holds.hold_only(&ended, &Bench::source(D)));
        assert_eq!(holds.held(), None);
        bench.register_next();
        assert!(!bench.is_held(D));

        // A refused hold leaves the present one as it is.
        bench.debug(E);
        assert!(!holds.hold_only(&ended, &Bench::source(D)));
        assert!(bench.is_held(E) && !bench.is_held(D));
        holds.release();
        bench.stop();
    }

    #[test]
    fn a_hold_and_a_renewal_that_overlap_never_leave_a_generation_without_the_hold() {
        let source = Bench::source(D);
        for _ in 0..200 {
            let holds = DebugHolds::default();
            let [ended, next] = [0; 2].map(|_| RunGeneration::new("abc123"));
            let target = ended.scope().target(&Bench::task(D));
            holds.registered(&ended);
            let (barrier, other) = (Arc::new(std::sync::Barrier::new(2)), holds.clone());
            let renewal = std::thread::spawn({
                let (barrier, next) = (barrier.clone(), next.clone());
                move || {
                    barrier.wait();
                    other.retired(ended.scope());
                    other.registered(&next);
                }
            });
            barrier.wait();
            let held = holds.hold_only(&target, &source);
            renewal.join().unwrap();
            let request =
                next.samples_request(&Bench::task(D), source.clone(), false, Instant::now());
            assert_eq!(request.is_held(), held);
        }
    }

    #[test]
    fn moving_the_hold_lets_only_the_previous_source_run() {
        let bench = Bench::new();
        let holds = bench.runs.debug_holds();
        bench.debug(D);
        let previous = bench.test(D);
        // The same source stays held, without a gap.
        bench.debug(D);
        bench.runs.assert_none_started();
        bench.debug(E);
        bench.run_through(&previous);
        let next = bench.test(E);
        bench.runs.assert_none_started();
        holds.release();
        bench.run_through(&next);
        bench.stop();
    }

    #[test]
    fn a_hold_does_not_reach_another_contest_or_another_source_of_the_problem() {
        let bench = Bench::new();
        let holds = bench.runs.debug_holds();
        bench.debug(D);
        let mut contest = bench.contest.clone();
        contest.contest_id = "abc124".into();
        let (generation, _) = bench.runs.register(&contest);
        let same_names =
            generation.samples_request(&Bench::task(D), Bench::source(D), false, Instant::now());
        assert!(!same_names.is_held());
        let alternate = bench.generation.samples_request(
            &Bench::task(D),
            SourceName::fixture(&["D"], "D.2.cpp"),
            false,
            Instant::now(),
        );
        assert!(!alternate.is_held());
        // The end of the other contest leaves the hold alone.
        bench.runs.invalidate(generation.scope());
        assert!(bench.is_held(D));
        holds.release();
        bench.stop();
    }

    #[test]
    fn a_stopped_or_failed_worker_accepts_no_runs() {
        for fails in [false, true] {
            let generation = RunGeneration::new("abc123");
            let holds = DebugHolds::default();
            holds.registered(&generation);
            let (messages, _messages) = mpsc::channel();
            let contexts = RunWorker::fixture_contexts(generation.scope().clone(), messages);
            let control = WorkerControl {
                debug_holds: holds.clone(),
                ..WorkerControl::new(contexts)
            };
            if fails {
                report_worker_failure(&control, &io::Error::other("failed"));
            } else {
                control.begin_shutdown();
            }
            assert!(!holds.is_registered(generation.scope()));
        }
    }

    #[test]
    fn the_next_worker_of_the_runtime_registers_held_generations() {
        let holds = DebugHolds::default();
        let register = |worker: &RunWorker| {
            let scope = RunScope::new("abc123");
            let context =
                RunContext::fixture(PathBuf::new(), scope, Vec::new(), RunnerConfig::default());
            worker.register_retained(context).unwrap().0
        };
        let first = RunWorker::start_workspace_with(holds.clone()).unwrap();
        let ended = register(&first);
        let source = Bench::source(D);
        assert!(holds.hold_only(&ended.scope().target(&Bench::task(D)), &source));
        first.stop_and_join().unwrap();
        assert!(!holds.is_registered(ended.scope()));

        let second = RunWorker::start_workspace_with(holds.clone()).unwrap();
        let next = register(&second);
        let request = next.samples_request(&Bench::task(D), source, false, Instant::now());
        assert!(holds.is_registered(next.scope()) && request.is_held());
        holds.release();
        assert!(!request.is_held());
        second.stop_and_join().unwrap();
    }
}
