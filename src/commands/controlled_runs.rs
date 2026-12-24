//! A real `RunWorker` whose attempts run no program. Each attempt ends when the test finishes
//! it, or when the worker cancels it. Both Watches use it to check the order of runs.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::attempt_executor::{RunContext, spawn_with};
use super::watch_worker::RunWorker;
use crate::attempt::{AttemptCancellation, clean_cancellation_io_error, run_attempt};
use crate::config::RunnerConfig;
use crate::language::Language;
use crate::model::Contest;
use crate::source_name::SourceName;
use crate::tui::message::{
    Message, RegisteredGenerations, RunGeneration, RunKind, RunRequest, RunResults, RunScope,
    RunWorkerCommand, UserInputRunSnapshot, UserInputRunTarget,
};

const LIMIT: Duration = Duration::from_secs(8);

pub(crate) struct ControlledRuns {
    worker: Arc<RunWorker>,
    started: Receiver<ControlledRun>,
    barrier: RunGeneration,
    barrier_messages: Receiver<Message>,
}

pub(crate) struct ControlledRun {
    pub(crate) request: RunRequest,
    cancellation: Arc<Mutex<Option<Arc<AttemptCancellation>>>>,
    finish: Sender<()>,
    /// Disconnected once the worker can receive the completion of this attempt.
    ended: Receiver<()>,
}

/// The explicit operations that preempt normal tests.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Operation {
    Stress,
    UserInput,
}

impl Operation {
    pub(crate) const ALL: [Self; 2] = [Self::Stress, Self::UserInput];
    pub(crate) const INPUT_ID: u64 = 7;
    pub(crate) const INPUT: &'static str = "stdin";

    /// Issues the request now. The source must be the current one of its problem, selected
    /// at `source_revision`.
    pub(crate) fn issue(
        self,
        generation: &RunGeneration,
        task_id: &str,
        source: &SourceName,
        source_revision: u64,
    ) -> RunRequest {
        let kind = match self {
            Self::Stress => RunKind::Stress {
                base_seed: 1,
                count: None,
            },
            Self::UserInput => RunKind::UserInput(Arc::new(UserInputRunSnapshot {
                problem_index: source.index().into(),
                target: UserInputRunTarget::Persisted(Self::INPUT_ID),
                input: Arc::from(Self::INPUT),
                source_revision,
                start_gate: generation.source_gate(task_id),
            })),
        };
        generation.request(task_id, source.clone(), false, kind)
    }
}

impl ControlledRun {
    /// Returns after the attempt ended, so a worker settled afterwards has handled its end.
    #[track_caller]
    pub(crate) fn finish(&self) {
        self.finish.send(()).unwrap();
        self.wait_ended();
    }

    /// Whether the worker asked this attempt to stop. Settle the worker first. Like `finish`,
    /// returns after the end of an attempt that was asked to.
    #[track_caller]
    pub(crate) fn is_cancelled(&self) -> bool {
        let cancelled = self
            .cancellation
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|cancellation| cancellation.is_requested());
        if cancelled {
            self.wait_ended();
        }
        cancelled
    }

    #[track_caller]
    fn wait_ended(&self) {
        assert_eq!(
            self.ended.recv_timeout(LIMIT),
            Err(RecvTimeoutError::Disconnected),
            "the attempt did not end"
        );
    }
}

impl ControlledRuns {
    pub(crate) fn start() -> Self {
        let (started_tx, started) = mpsc::channel();
        let (message_tx, barrier_messages) = mpsc::channel();
        let barrier = RunGeneration::new("run-barrier");
        let worker = RunWorker::start_with_test_attempt(
            barrier.scope().clone(),
            message_tx,
            move |request, completion| {
                let (finish, finished) = mpsc::channel();
                let cancellation = Arc::new(Mutex::new(None));
                let shared = cancellation.clone();
                let (ready_tx, ready) = mpsc::channel();
                // Passes the completion on, to know when the worker can receive it.
                let (completed, completions) = mpsc::channel();
                let (ended_tx, ended) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ended = ended_tx;
                    for completed in completions {
                        let _ = completion.send(completed);
                    }
                });
                let attempt = spawn_with(request.clone(), completed, move |cancellation| {
                    *shared.lock().unwrap() = Some(cancellation.clone());
                    ready_tx.send(()).unwrap();
                    run_attempt(&cancellation, |is_cancelled| {
                        loop {
                            if is_cancelled() {
                                return Err(clean_cancellation_io_error().into());
                            }
                            match finished.recv_timeout(Duration::from_millis(2)) {
                                Ok(()) => return Ok(()),
                                Err(RecvTimeoutError::Timeout) => {}
                                Err(RecvTimeoutError::Disconnected) => {
                                    std::thread::sleep(Duration::from_millis(2));
                                }
                            }
                        }
                    })
                });
                // The worker thread reports the attempt, so a settled worker has reported
                // every attempt that it started.
                ready.recv().unwrap();
                started_tx
                    .send(ControlledRun {
                        request,
                        cancellation,
                        finish,
                        ended,
                    })
                    .unwrap();
                attempt
            },
        )
        .unwrap();
        Self {
            worker: Arc::new(worker),
            started,
            barrier,
            barrier_messages,
        }
    }

    /// Registers a contest as a contest session does, without any file.
    pub(crate) fn register(&self, contest: &Contest) -> (RunGeneration, RunResults) {
        self.worker
            .register_retained(RunContext::fixture(
                PathBuf::new(),
                RunScope::new(&contest.contest_id),
                contest.problems.clone(),
                RunnerConfig::default(),
            ))
            .unwrap()
    }

    pub(crate) fn sender(&self) -> Sender<RunWorkerCommand> {
        self.worker.sender()
    }

    /// Ends the generation like a Refresh or an exit to Home.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
    pub(crate) fn invalidate(&self, scope: &RunScope) {
        self.worker.invalidate_and_join(scope).unwrap();
    }

    /// Stops the worker, and checks that it started nothing that was not taken.
    #[track_caller]
    pub(crate) fn stop(self) {
        let Self {
            worker, started, ..
        } = self;
        Arc::into_inner(worker)
            .expect("the worker is still in use")
            .stop_and_join()
            .unwrap();
        assert!(started.try_recv().is_err());
    }

    pub(super) fn worker(&self) -> Arc<RunWorker> {
        self.worker.clone()
    }

    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
    pub(crate) fn generations(&self) -> RegisteredGenerations {
        self.worker.generations()
    }

    #[track_caller]
    pub(crate) fn next(&self) -> ControlledRun {
        self.started
            .recv_timeout(LIMIT)
            .expect("the worker started no attempt")
    }

    /// No attempt was started and not taken yet.
    #[track_caller]
    pub(crate) fn assert_none_started(&self) {
        self.settle();
        match self.started.try_recv() {
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => panic!("the worker ended"),
            Ok(run) => panic!("unexpected attempt: {:?}", run.request),
        }
    }

    /// Returns after the worker processed every command sent before, and then went through a
    /// whole turn, which starts the next attempt if one can start.
    #[track_caller]
    pub(crate) fn settle(&self) {
        for _ in 0..2 {
            // The worker rejects this request without a change of its state.
            let source = SourceName::primary_fixture("A", Language::Cpp);
            let request = self
                .barrier
                .request("barrier", source.clone(), false, RunKind::Samples);
            assert!(self.barrier.retire_source(&request.target, &source));
            let run_id = request.run_id;
            self.worker
                .sender()
                .send(RunWorkerCommand::Run(request))
                .unwrap();
            let message = self.barrier_messages.recv_timeout(LIMIT).unwrap();
            assert!(matches!(message, Message::RunRejected { run_id: id, .. } if id == run_id));
            // Retirements are handled at the start of a turn.
            self.worker
                .invalidate_and_join(&RunScope::new("run-turn"))
                .unwrap();
        }
    }
}
