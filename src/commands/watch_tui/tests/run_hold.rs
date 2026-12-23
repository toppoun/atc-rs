//! A hold of the normal tests across contest views, with the real worker and sessions.

use super::*;
use crate::source_name::SourceName;
use crate::tui::app::{RunPhase, WatchApp};

fn open(root: &Path, id: &str, context: &AppContext, runs: &WorkspaceRuns) -> ContestSession {
    ContestSession::start_entry(
        PreparedContestEntry {
            input: PreparedWatchInput::load(&root.join(id), Some(id)).unwrap(),
            environment: ContestEnvironment::new(
                Config::parse("[watch]\ncross_contest = true\n").unwrap(),
            ),
        },
        context,
        runs,
    )
    .unwrap()
}

fn view(session: &ContestSession) -> WatchApp {
    let mut app = WatchApp::new_with_run_generation(
        &session.input.contest,
        session.run_generation.clone(),
        session.input.sample_counts.clone(),
        session.input.stress_cases.clone(),
        session.input.user_inputs.clone(),
    )
    .unwrap();
    app.attach_run_view(session.results.attach(session.message_tx.clone()).unwrap())
        .unwrap();
    app
}

fn run_test(session: &ContestSession, app: &mut WatchApp) -> u64 {
    app.select_source(0, session.input.destination.join("A.py"), Language::Python);
    let request = app.queue_run(0).unwrap();
    let run_id = request.run_id;
    session.run_tx.send(RunWorkerCommand::Run(request)).unwrap();
    run_id
}

fn wait_finished(app: &mut WatchApp) {
    SavedViewTerminal::wait("completing the sample run", || {
        app.apply_execution_updates();
        (app.problems()[0].run.phase == RunPhase::NoSamples).then_some(())
    });
}

#[test]
fn a_hold_lasts_through_a_contest_switch_and_back_and_then_runs_the_test() {
    let root = tempfile::tempdir().unwrap();
    write_empty_workspace(root.path());
    for id in ["abc481", "abc482"] {
        let contest = Contest {
            contest_id: id.into(),
            problems: vec![problem_for(id, "A")],
        };
        workspace::save_metadata(&root.path().join(id), &contest).unwrap();
        std::fs::write(root.path().join(id).join("A.py"), "pass\n").unwrap();
    }
    let context = AppContext::from_launch_root(root.path()).unwrap();
    let mut runs = WorkspaceRuns::default();

    let session = open(root.path(), "abc481", &context, &runs);
    assert!(session.workspace_watched);
    let scope = session.run_generation.scope().clone();
    let source = SourceName::primary_fixture("A", Language::Python);
    let hold = session
        .run_generation
        .hold_samples(&scope.target("abc481_a"), &source)
        .unwrap();
    let mut app = view(&session);
    let held = run_test(&session, &mut app);
    drop(app);
    runs.retire_contest(session).unwrap();

    // The worker accepted the held test before this one, and still runs this one.
    let session = open(root.path(), "abc482", &context, &runs);
    let mut app = view(&session);
    run_test(&session, &mut app);
    wait_finished(&mut app);
    drop(app);
    runs.retire_contest(session).unwrap();

    let session = open(root.path(), "abc481", &context, &runs);
    assert_eq!(*session.run_generation.scope(), scope);
    let mut app = view(&session);
    assert_eq!(app.problems()[0].run.phase, RunPhase::Queued);
    hold.release();
    wait_finished(&mut app);
    assert_eq!(app.problems()[0].run.id, Some(held));
    drop(app);
    runs.retire_contest(session).unwrap();
    runs.shutdown().unwrap();
}
