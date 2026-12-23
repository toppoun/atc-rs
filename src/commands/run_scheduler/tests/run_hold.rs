//! Arrival and start order while the normal tests of a source are held.

use std::time::Instant;

use super::*;
use crate::commands::controlled_runs::Operation;
use crate::tui::message::{RunGeneration, RunHoldGuard};

const D: usize = 0;
const E: usize = 1;
const F: usize = 2;

struct Requests(RunGeneration);

impl Requests {
    fn new() -> Self {
        Self(RunGeneration::fixture(RunScope::fixture()))
    }

    fn task(problem: usize) -> String {
        format!("abc123_{problem}")
    }

    fn source() -> SourceName {
        SourceName::primary_fixture("A", Language::Cpp)
    }

    fn hold(&self, problem: usize) -> RunHoldGuard {
        self.try_hold(problem).expect("a hold is in progress")
    }

    fn try_hold(&self, problem: usize) -> Option<RunHoldGuard> {
        self.0
            .hold_samples(&RunTarget::fixture(problem), &Self::source())
    }

    fn saved(&self, problem: usize, detected_at: Instant) -> RunRequest {
        self.0
            .samples_request(&Self::task(problem), Self::source(), false, detected_at)
    }

    fn samples(&self, problem: usize) -> RunRequest {
        self.saved(problem, Instant::now())
    }

    fn operation(&self, operation: Operation, problem: usize) -> RunRequest {
        let (task, source) = (Self::task(problem), Self::source());
        let revision = self.0.source_gate(&task).select_source(&source);
        operation.issue(&self.0, &task, &source, revision)
    }
}

fn accept(scheduler: &mut RunScheduler, request: &RunRequest) -> bool {
    let RequestArrival::Accepted { cancel_active } = scheduler.request_arrived(request.clone())
    else {
        panic!("rejected {request:?}");
    };
    assert_invariants(scheduler);
    cancel_active
}

fn displaced(scheduler: &RunScheduler, request: &RunRequest) -> Vec<RunId> {
    scheduler
        .displaced_by(request, RunScheduler::arrival_order(request))
        .iter()
        .map(|request| request.run_id)
        .collect()
}

/// Ends the active attempt as a finished one, and starts the next.
fn next_after_active(scheduler: &mut RunScheduler) -> Option<RunRequest> {
    scheduler.retire_active().expect("an active attempt");
    scheduler.start_next()
}

#[test]
fn a_save_detected_before_a_later_operation_never_cancels_it() {
    for operation in Operation::ALL {
        for released_first in [false, true] {
            let requests = Requests::new();
            let mut scheduler = RunScheduler::default();
            let hold = requests.hold(D);
            let detected_at = Instant::now();
            let later = requests.operation(operation, E);
            start(&mut scheduler, later.clone());
            let hold = if released_first {
                hold.release();
                None
            } else {
                Some(hold)
            };
            let save = requests.saved(D, detected_at);
            assert!(displaced(&scheduler, &save).is_empty());
            assert!(!accept(&mut scheduler, &save));
            assert_eq!(foreground_id(&scheduler), None);
            assert_eq!(pending_ids(&scheduler), [(D, save.run_id)]);
            if let Some(hold) = hold {
                hold.release();
            }
            assert!(!scheduler.active.as_ref().unwrap().cancel_requested);
            assert_eq!(next_after_active(&mut scheduler), Some(save));
        }
    }
}

#[test]
fn an_operation_issued_at_the_detection_time_counts_as_later() {
    let requests = Requests::new();
    let mut scheduler = RunScheduler::default();
    let _hold = requests.hold(D);
    let operation = requests.operation(Operation::Stress, E);
    start(&mut scheduler, operation.clone());
    let save = requests.saved(D, operation.issued_at);
    assert!(!accept(&mut scheduler, &save));
}

#[test]
fn an_operation_older_than_the_save_is_cancelled_active_or_waiting() {
    for operation in Operation::ALL {
        let requests = Requests::new();
        let mut scheduler = RunScheduler::default();
        let older = requests.operation(operation, E);
        start(&mut scheduler, older.clone());
        let hold = requests.hold(D);
        let save = requests.samples(D);
        assert_eq!(displaced(&scheduler, &save), [older.run_id]);
        assert!(accept(&mut scheduler, &save));
        assert_eq!(next_after_active(&mut scheduler), None, "D is held");
        hold.release();
        assert_eq!(scheduler.start_next(), Some(save));

        // Waiting for the attempt that it preempted.
        let mut scheduler = RunScheduler::default();
        let samples = requests.samples(F);
        start(&mut scheduler, samples.clone());
        let older = requests.operation(operation, E);
        assert!(accept(&mut scheduler, &older));
        let _hold = requests.hold(D);
        let save = requests.samples(D);
        assert_eq!(displaced(&scheduler, &save), [older.run_id]);
        assert!(
            !accept(&mut scheduler, &save),
            "F is being cancelled already"
        );
        assert_eq!(foreground_id(&scheduler), Some((D, save.run_id)));
        assert!(scheduler.pending.is_empty());
    }
}

#[test]
fn a_later_operation_that_still_waits_keeps_the_foreground() {
    for operation in Operation::ALL {
        let requests = Requests::new();
        let mut scheduler = RunScheduler::default();
        let samples = requests.samples(F);
        start(&mut scheduler, samples.clone());
        let hold = requests.hold(D);
        let detected_at = Instant::now();
        let later = requests.operation(operation, E);
        assert!(accept(&mut scheduler, &later));
        let save = requests.saved(D, detected_at);
        assert!(displaced(&scheduler, &save).is_empty());
        assert!(!accept(&mut scheduler, &save));
        assert_eq!(foreground_id(&scheduler), Some((E, later.run_id)));
        assert_eq!(pending_ids(&scheduler), [(D, save.run_id)]);
        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        hold.release();
        assert_eq!(scheduler.start_next(), Some(later));
        assert_eq!(next_after_active(&mut scheduler), Some(save));
        assert_eq!(next_after_active(&mut scheduler), Some(samples));
    }
}

#[test]
fn an_operation_on_the_same_problem_is_cancelled_by_the_save_whatever_their_times() {
    for operation in Operation::ALL {
        let requests = Requests::new();
        let mut scheduler = RunScheduler::default();
        let _hold = requests.hold(D);
        let detected_at = Instant::now();
        let same = requests.operation(operation, D);
        start(&mut scheduler, same.clone());
        let save = requests.saved(D, detected_at);
        assert_eq!(displaced(&scheduler, &save), [same.run_id]);
        assert!(accept(&mut scheduler, &save));
        assert_eq!(foreground_id(&scheduler), Some((D, save.run_id)));
        assert_eq!(next_after_active(&mut scheduler), None);
    }
}

#[test]
fn an_operation_on_the_held_problem_preempts_other_tests_and_replaces_the_held_one() {
    for operation in Operation::ALL {
        let requests = Requests::new();
        let mut scheduler = RunScheduler::default();
        let other = requests.samples(E);
        start(&mut scheduler, other.clone());
        let hold = requests.hold(D);
        assert!(!accept(&mut scheduler, &requests.samples(D)));
        let same = requests.operation(operation, D);
        assert!(accept(&mut scheduler, &same), "E is preempted as usual");
        let retired = scheduler.retire_active().unwrap();
        assert!(scheduler.requeue_retired(retired));
        assert_eq!(scheduler.start_next(), Some(same), "without a release");
        hold.release();
        assert_eq!(next_after_active(&mut scheduler), Some(other));
        assert_eq!(next_after_active(&mut scheduler), None);
    }
}

#[test]
fn a_held_test_leaves_other_tests_running_and_lets_them_start() {
    let requests = Requests::new();
    let mut scheduler = RunScheduler::default();
    let running = requests.samples(E);
    start(&mut scheduler, running.clone());
    let hold = requests.hold(D);
    let first = requests.samples(D);
    assert!(!accept(&mut scheduler, &first));
    let latest = requests.samples(D);
    assert!(!accept(&mut scheduler, &latest));
    assert_eq!(foreground_id(&scheduler), Some((D, latest.run_id)));
    let other = requests.samples(F);
    assert!(accept(&mut scheduler, &other));
    let retired = scheduler.retire_active().unwrap();
    assert!(scheduler.requeue_retired(retired));
    assert_eq!(scheduler.start_next(), Some(other));
    assert_eq!(next_after_active(&mut scheduler), Some(running));
    assert_eq!(next_after_active(&mut scheduler), None);
    assert_eq!(pending_ids(&scheduler), [(D, latest.run_id)]);
    hold.release();
    assert_eq!(scheduler.start_next(), Some(latest));
    assert_eq!(next_after_active(&mut scheduler), None);
}

#[test]
fn tests_queued_before_the_hold_and_requeued_tests_wait_as_well() {
    let requests = Requests::new();
    let mut scheduler = RunScheduler::default();
    let requeued = requests.samples(D);
    start(&mut scheduler, requeued.clone());
    let blocking = requests.operation(Operation::Stress, E);
    assert!(accept(&mut scheduler, &blocking));
    let hold = requests.hold(D);
    assert!(requests.try_hold(D).is_none(), "one hold at a time");
    let retired = scheduler.retire_active().unwrap();
    assert!(scheduler.requeue_retired(retired));
    assert_eq!(scheduler.start_next(), Some(blocking));
    assert_eq!(next_after_active(&mut scheduler), None);
    hold.release();
    assert_eq!(scheduler.start_next(), Some(requeued.clone()));

    // Queued, never started, and issued before the hold.
    let mut scheduler = RunScheduler::default();
    let queued = requests.samples(D);
    accept(&mut scheduler, &queued);
    let hold = requests.hold(D);
    assert_eq!(scheduler.start_next(), None);
    hold.release();
    assert_eq!(scheduler.start_next(), Some(queued));
}

#[test]
fn a_test_issued_before_the_hold_and_admitted_during_it_stops_no_other_problem() {
    let requests = Requests::new();
    let issued_before = requests.samples(D);
    let _hold = requests.hold(D);
    let mut scheduler = RunScheduler::default();
    start(&mut scheduler, requests.samples(E));
    assert!(!accept(&mut scheduler, &issued_before));

    let issued_before = requests.samples(F);
    let _hold = requests.hold(F);
    for operation in Operation::ALL {
        let mut scheduler = RunScheduler::default();
        start(&mut scheduler, requests.operation(operation, E));
        assert!(!accept(&mut scheduler, &issued_before));
    }
}

#[test]
fn abandoned_tests_are_refused_without_a_change_and_admitted_ones_are_taken_out() {
    let requests = Requests::new();
    let mut scheduler = RunScheduler::default();
    let running = requests.operation(Operation::Stress, E);
    let hold = requests.hold(D);
    let admitted = requests.samples(D);
    let late = requests.samples(D);
    start(&mut scheduler, running.clone());
    accept(&mut scheduler, &admitted);
    assert!(scheduler.take_abandoned().is_empty());
    drop(hold);
    assert_eq!(
        scheduler.request_arrived(late),
        RequestArrival::IgnoredStale
    );
    assert_eq!(scheduler.active_request(), Some(running));
    assert_eq!(scheduler.take_abandoned(), [admitted]);
    assert!(scheduler.take_abandoned().is_empty());
    assert_eq!(next_after_active(&mut scheduler), None);

    let next = requests.samples(D);
    accept(&mut scheduler, &next);
    assert_eq!(scheduler.start_next(), Some(next));
}

#[test]
fn a_held_test_whose_source_was_removed_is_retired_without_a_release() {
    let requests = Requests::new();
    let mut scheduler = RunScheduler::default();
    let hold = requests.hold(D);
    let removed = requests.samples(D);
    accept(&mut scheduler, &removed);
    requests.0.retire_source(&removed.target, &removed.source);
    let mut retired = Vec::new();
    assert_eq!(
        scheduler.start_next_with_retirement(|request| retired.push(request.clone())),
        None
    );
    assert_eq!(retired, [removed]);
    let recreated = requests.samples(D);
    accept(&mut scheduler, &recreated);
    assert_eq!(
        scheduler.start_next(),
        None,
        "the hold still covers the name"
    );
    hold.release();
    assert_eq!(scheduler.start_next(), Some(recreated));
}
