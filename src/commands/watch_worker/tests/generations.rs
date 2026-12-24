//! What the workers tell about the generations that accept runs.

use super::*;

/// Registers the next generation of a contest, as a contest session does.
fn register(worker: &RunWorker, contest_id: &str) -> RunScope {
    let scope = RunScope::new(contest_id);
    let context = RunContext::fixture(
        PathBuf::new(),
        scope.clone(),
        Vec::new(),
        RunnerConfig::default(),
    );
    worker.register_retained(context).unwrap();
    scope
}

#[test]
fn a_generation_accepts_runs_from_its_registration_until_it_ends() {
    let generations = RegisteredGenerations::default();
    let worker = RunWorker::start_workspace_with(generations.clone()).unwrap();
    let [ended, other] = ["abc123", "abc124"].map(|id| register(&worker, id));
    assert!(generations.is_registered(&ended) && generations.is_registered(&other));
    worker.invalidate_and_join(&ended).unwrap();
    assert!(!generations.is_registered(&ended) && generations.is_registered(&other));
    // The next generation of the same contest is another one.
    let next = register(&worker, "abc123");
    assert!(generations.is_registered(&next) && !generations.is_registered(&ended));
    worker.stop_and_join().unwrap();
}

#[test]
fn a_stopped_or_failed_worker_accepts_no_runs() {
    for fails in [false, true] {
        let scope = RunScope::new("abc123");
        let generations = RegisteredGenerations::default();
        generations.registered(&scope);
        let (messages, _messages) = mpsc::channel();
        let control = WorkerControl {
            generations: generations.clone(),
            ..WorkerControl::new(RunWorker::fixture_contexts(scope.clone(), messages))
        };
        if fails {
            report_worker_failure(&control, &io::Error::other("failed"));
        } else {
            control.begin_shutdown();
        }
        assert!(!generations.is_registered(&scope));
    }
}

#[test]
fn the_next_worker_of_the_runtime_tells_the_same_one_about_its_generations() {
    let generations = RegisteredGenerations::default();
    let first = RunWorker::start_workspace_with(generations.clone()).unwrap();
    let ended = register(&first, "abc123");
    assert!(generations.is_registered(&ended));
    first.stop_and_join().unwrap();
    assert!(!generations.is_registered(&ended));

    let second = RunWorker::start_workspace_with(generations.clone()).unwrap();
    let next = register(&second, "abc123");
    assert!(generations.is_registered(&next) && !generations.is_registered(&ended));
    second.stop_and_join().unwrap();
    assert!(!generations.is_registered(&next));
}
