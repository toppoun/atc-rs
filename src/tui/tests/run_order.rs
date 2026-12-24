//! The order of runs in the single-contest Watch.

use super::*;
use crate::commands::controlled_runs::{ControlledRun, ControlledRuns, Operation};
use crate::source_name::SourceName;
use crate::tui::message::UserInputRunStatus;

const D: usize = 0;
const E: usize = 1;

/// The Watch as one contest session has it, with a worker that runs no program.
struct Watch {
    runs: ControlledRuns,
    app: WatchApp,
    messages: Sender<Message>,
    inbox: Receiver<Message>,
}

impl Watch {
    fn new() -> Self {
        let contest = contest_with_problems(&[1, 1]);
        let runs = ControlledRuns::start();
        let (generation, results) = runs.register(&contest);
        let (messages, inbox) = mpsc::channel();
        let input = || {
            app::UserInputState::loaded(vec![app::PersistedUserInputState {
                id: Operation::INPUT_ID,
                content: Operation::INPUT.into(),
            }])
        };
        let mut app = WatchApp::new_with_run_generation(
            &contest,
            generation,
            vec![1, 1],
            vec![None, None],
            vec![input(), input()],
        )
        .unwrap();
        app.attach_run_view(results.attach(messages.clone()).unwrap())
            .unwrap();
        for problem in [D, E] {
            let path = PathBuf::from(Self::source(problem).file_name());
            app.select_source(problem, path, Language::Cpp);
        }
        Self {
            runs,
            app,
            messages,
            inbox,
        }
    }

    fn source(problem: usize) -> SourceName {
        SourceName::primary_fixture(["A", "B"][problem], Language::Cpp)
    }

    /// The save of the problem has arrived, and is not handled yet.
    fn arrive(&self, problem: usize) {
        let name = Self::source(problem);
        self.messages
            .send(Message::SourceChanged {
                problem,
                path: PathBuf::from(name.file_name()),
                name,
                detected_at: Instant::now(),
            })
            .unwrap();
    }

    fn handle(&mut self) {
        handle_messages(&mut self.app, &self.inbox, &self.runs.sender()).unwrap();
        self.runs.settle();
        self.app.apply_execution_updates();
    }

    fn save(&mut self, problem: usize) {
        self.arrive(problem);
        self.handle();
    }

    fn remove(&mut self, problem: usize) {
        let name = Self::source(problem);
        self.messages
            .send(Message::SourceRemoved {
                problem,
                path: PathBuf::from(name.file_name()),
                name,
            })
            .unwrap();
        self.handle();
    }

    fn press(&mut self, code: KeyCode) {
        let key = key(code, KeyEventKind::Press);
        assert!(handle_key_event(&mut self.app, key, &self.runs.sender()).unwrap());
    }

    /// `r` on the problem. An open editor of a User Input takes the key, so it is closed first.
    fn rerun(&mut self, problem: usize) {
        self.app.select_problem(problem);
        if self.app.user_input_editor_active() {
            self.press(KeyCode::Escape);
        }
        self.press(KeyCode::Char('r'));
        self.handle();
    }

    /// Asks for the normal test, with `r` or with a save.
    fn test(&mut self, problem: usize, rerun: bool) {
        if rerun {
            self.rerun(problem);
        } else {
            self.save(problem);
        }
    }

    fn operate(&mut self, operation: Operation, problem: usize) {
        self.app.select_problem(problem);
        let sender = self.runs.sender();
        match operation {
            Operation::Stress => {
                let request = self.app.queue_stress(problem, 1).unwrap();
                send_run_request(&sender, request).unwrap();
            }
            Operation::UserInput => {
                select_sync_input(&mut self.app, Operation::INPUT_ID);
                if self.app.selected_user_input_edit().is_none() {
                    self.app.begin_selected_user_input_edit().unwrap();
                }
                assert!(run_selected_user_input(&mut self.app, None));
                flush_user_input_run_requests(&mut self.app, &sender).unwrap();
            }
        }
        self.runs.settle();
        self.app.apply_execution_updates();
    }

    /// `operate`, and the attempt that it starts.
    #[track_caller]
    fn start(&mut self, operation: Operation, problem: usize) -> ControlledRun {
        self.operate(operation, problem);
        let run = self.runs.next();
        assert_eq!(run.request.target, self.app.run_target(problem));
        assert_ne!(run.request.kind, message::RunKind::Samples);
        run
    }

    /// What is displayed of the User Input that `operate` runs, if it has a result.
    fn input_status(&self, problem: usize) -> Option<UserInputRunStatus> {
        let inputs = self.app.problems()[problem].user_inputs.ready().unwrap();
        inputs
            .last_run(app::UserInputSelection::Persisted(Operation::INPUT_ID))
            .map(|run| run.status)
    }

    fn shows_cancelled(&self, operation: Operation, problem: usize) -> bool {
        match operation {
            Operation::Stress => {
                self.app.problems()[problem].stress.phase == app::StressPhase::Cancelled
            }
            Operation::UserInput => {
                self.input_status(problem).unwrap() == UserInputRunStatus::Cancelled
            }
        }
    }

    /// The next attempt is the displayed normal test of `problem`. Ends it.
    #[track_caller]
    fn run_latest_test(&mut self, problem: usize) {
        let run = self.runs.next();
        assert_eq!(run.request.target, self.app.run_target(problem));
        assert_eq!(run.request.kind, message::RunKind::Samples);
        assert_eq!(
            self.app.problems()[problem].run.id,
            Some(run.request.run_id)
        );
        assert!(!run.is_cancelled());
        run.finish();
    }

    #[track_caller]
    fn stop(self) {
        self.runs.assert_none_started();
        self.runs.stop();
    }
}

/// A save that is handled late counts as the later one, though it arrived before the operation.
#[test]
fn a_save_or_rerun_cancels_an_operation_on_any_problem_and_then_runs_once() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Test {
        Save,
        LateSave,
        Rerun,
    }
    for operation in Operation::ALL {
        for on in [D, E] {
            for test in [Test::Save, Test::LateSave, Test::Rerun] {
                let mut watch = Watch::new();
                if test == Test::LateSave {
                    watch.arrive(D);
                }
                let run = watch.start(operation, on);
                match test {
                    Test::Save => watch.save(D),
                    Test::LateSave => watch.handle(),
                    Test::Rerun => watch.rerun(D),
                }
                assert!(run.is_cancelled(), "{operation:?} on {on}, {test:?}");
                if on == D && test != Test::Rerun && matches!(operation, Operation::UserInput) {
                    // A save takes the results of the User Inputs of its problem away.
                    assert_eq!(watch.input_status(D), None);
                } else {
                    assert!(watch.shows_cancelled(operation, on));
                }
                watch.run_latest_test(D);
                watch.stop();
            }
        }
    }
}

#[test]
fn an_operation_interrupts_a_test_and_only_that_of_another_problem_runs_again() {
    for operation in Operation::ALL {
        for on in [D, E] {
            for rerun in [false, true] {
                let mut watch = Watch::new();
                watch.test(D, rerun);
                let test = watch.runs.next();
                let run = watch.start(operation, on);
                assert!(test.is_cancelled());
                watch.runs.assert_none_started();
                assert!(!run.is_cancelled());
                assert!(!watch.shows_cancelled(operation, on));
                run.finish();
                if on == E {
                    let displayed = watch.app.problems()[D].run.id;
                    assert_eq!(displayed, Some(test.request.run_id));
                    watch.run_latest_test(D);
                }
                watch.stop();
            }
        }
    }
}

#[test]
fn of_successive_saves_and_reruns_only_the_last_one_runs_to_its_end() {
    let mut watch = Watch::new();
    watch.save(D);
    for rerun in [false, true, true, false] {
        let replaced = watch.runs.next();
        watch.test(D, rerun);
        assert!(replaced.is_cancelled());
    }
    watch.run_latest_test(D);
    watch.stop();
}

#[test]
fn a_removed_source_does_not_run_again_and_a_new_one_of_its_name_does() {
    for operation in Operation::ALL {
        for recreated in [false, true] {
            let mut watch = Watch::new();
            watch.save(D);
            let removed = watch.runs.next();
            let run = watch.start(operation, E);
            assert!(removed.is_cancelled());
            // Its test waits to run again.
            watch.remove(D);
            assert!(!run.is_cancelled());
            if recreated {
                watch.save(D);
                assert!(run.is_cancelled());
                let displayed = watch.app.problems()[D].run.id;
                assert_ne!(displayed, Some(removed.request.run_id));
                watch.run_latest_test(D);
            } else {
                run.finish();
            }
            watch.stop();
        }
    }
}

#[test]
fn a_save_counts_from_its_detection_and_other_operations_from_their_issue() {
    let mut app = app_with_problems(&[1]);
    let (tx, rx) = mpsc::channel();
    let (run_tx, run_rx) = mpsc::channel();
    let detected_at = Instant::now();
    tx.send(Message::SourceChanged {
        problem: 0,
        path: PathBuf::from("A.cpp"),
        name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
        detected_at,
    })
    .unwrap();
    let handled_at = Instant::now();
    assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
    assert_eq!(received_run(&run_rx).issued_at, detected_at);

    assert!(queue_problem_run(&mut app, 0, &run_tx).unwrap());
    assert!(received_run(&run_rx).issued_at >= handled_at);
    assert!(app.queue_stress(0, 1).unwrap().issued_at >= handled_at);
}
