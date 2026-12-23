//! A real `RunWorker` whose attempts run no program. Each attempt ends when the test finishes
//! it, or when the worker cancels it. Both Watches use it to check the order of runs.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::attempt_executor::spawn_with;
use super::watch_worker::RunWorker;
use crate::attempt::{AttemptCancellation, clean_cancellation_io_error, run_attempt};
use crate::language::Language;
use crate::source_name::SourceName;
use crate::tui::message::{
    Message, RunGeneration, RunKind, RunRequest, RunScope, RunWorkerCommand,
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
}

impl ControlledRun {
    pub(crate) fn finish(&self) {
        self.finish.send(()).unwrap();
    }

    /// Whether the worker asked this attempt to stop. Settle the worker first.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancellation
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|cancellation| cancellation.is_requested())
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
                let attempt = spawn_with(request.clone(), completion, move |cancellation| {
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

    pub(super) fn worker(&self) -> Arc<RunWorker> {
        self.worker.clone()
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
