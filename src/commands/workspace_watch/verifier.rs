//! Contest-level sample checks off the Workspace watch thread.
//!
//! One thread per Workspace watcher, started on first use. It only reads sample files and
//! reports a verdict for a token. The watch thread decides whether the verdict still applies
//! (same contest generation, no invalidation since the job was submitted) and admits or
//! rejects the saves that waited for it in their reserved order.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::workspace::diagnosis::WatchSamples;

use super::super::attempt_executor::RunContext;

/// Test hook called on the verifier thread before each check, with the contest ID and the
/// job's cancellation state. It can hold the check or fail it.
#[cfg(test)]
pub(super) type VerificationHook = dyn Fn(&str, &dyn Fn() -> bool) -> io::Result<()> + Send + Sync;

pub(super) struct Job {
    pub(super) token: u64,
    pub(super) context: Arc<RunContext>,
    /// Set when the result can no longer apply: the generation was retired or invalidated.
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) struct Verdict {
    pub(super) token: u64,
    pub(super) outcome: io::Result<WatchSamples>,
}

const MAX_QUEUED_CHECKS: usize = 8;
const MAX_QUEUED_VERDICTS: usize = 8;

#[derive(Default)]
struct PendingChecks {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

pub(super) enum Submit {
    Queued,
    Full,
    Ended(Job),
}

pub(super) struct SampleVerifier {
    jobs: Arc<PendingChecks>,
    verdicts: Option<mpsc::Receiver<Verdict>>,
    /// Disconnected once the thread has ended, by stop or by a panic.
    ended: mpsc::Receiver<()>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

pub(super) enum Taken {
    Verdict(Verdict),
    Empty,
    /// The thread has ended. Jobs without a verdict will never get one.
    Ended,
}

impl SampleVerifier {
    pub(super) fn spawn(
        lifetime: Arc<()>,
        wake: impl Fn() + Send + 'static,
        #[cfg(test)] hook: Option<Arc<VerificationHook>>,
    ) -> io::Result<Self> {
        let jobs = Arc::new(PendingChecks::default());
        let inbox = jobs.clone();
        let (verdicts, outbox) = mpsc::sync_channel(MAX_QUEUED_VERDICTS);
        let (alive, ended) = mpsc::channel::<()>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = shutdown.clone();
        let handle = thread::Builder::new()
            .name("atc-sample-verify".into())
            .spawn(move || {
                let _lifetime = lifetime;
                let _alive = alive;
                loop {
                    let mut pending = inbox
                        .jobs
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    while pending.is_empty() && !thread_shutdown.load(Ordering::Acquire) {
                        pending = inbox
                            .ready
                            .wait(pending)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                    if thread_shutdown.load(Ordering::Acquire) {
                        return;
                    }
                    let job = pending.pop_front().expect("pending check");
                    drop(pending);
                    let cancelled = || {
                        thread_shutdown.load(Ordering::Acquire)
                            || job.cancel.load(Ordering::Acquire)
                    };
                    let outcome = if cancelled() {
                        Err(cancelled_error())
                    } else {
                        #[cfg(test)]
                        let held = hook.as_ref().map_or(Ok(()), |hook| {
                            hook(job.context.generation.scope().contest_id(), &cancelled)
                        });
                        #[cfg(not(test))]
                        let held = Ok(());
                        held.and_then(|()| job.context.verify_watch_samples(&cancelled))
                    };
                    let verdict = Verdict {
                        token: job.token,
                        outcome,
                    };
                    if verdicts.send(verdict).is_err() {
                        return;
                    }
                    wake();
                }
            })?;
        Ok(Self {
            jobs,
            verdicts: Some(outbox),
            ended,
            shutdown,
            handle: Some(handle),
        })
    }

    pub(super) fn submit(&self, job: Job) -> Submit {
        let mut pending = self
            .jobs
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.shutdown.load(Ordering::Acquire)
            || matches!(self.ended.try_recv(), Err(mpsc::TryRecvError::Disconnected))
        {
            return Submit::Ended(job);
        }
        pending.retain(|job| !job.cancel.load(Ordering::Acquire));
        if pending.len() >= MAX_QUEUED_CHECKS {
            return Submit::Full;
        }
        pending.push_back(job);
        self.jobs.ready.notify_one();
        Submit::Queued
    }

    pub(super) fn discard_cancelled(&self) {
        self.jobs
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|job| !job.cancel.load(Ordering::Acquire));
    }

    #[cfg(test)]
    pub(super) fn pending_jobs(&self) -> usize {
        self.jobs.jobs.lock().unwrap().len()
    }

    pub(super) fn take(&self) -> Taken {
        let Some(verdicts) = &self.verdicts else {
            return Taken::Ended;
        };
        match verdicts.try_recv() {
            Ok(verdict) => Taken::Verdict(verdict),
            Err(mpsc::TryRecvError::Empty) => Taken::Empty,
            Err(mpsc::TryRecvError::Disconnected) => Taken::Ended,
        }
    }

    #[cfg(test)]
    pub(super) fn take_within(&self, limit: Duration) -> Taken {
        let Some(verdicts) = &self.verdicts else {
            return Taken::Ended;
        };
        match verdicts.recv_timeout(limit) {
            Ok(verdict) => Taken::Verdict(verdict),
            Err(mpsc::RecvTimeoutError::Timeout) => Taken::Empty,
            Err(mpsc::RecvTimeoutError::Disconnected) => Taken::Ended,
        }
    }

    #[cfg(test)]
    pub(super) fn wait_for_exit(&self, limit: Duration) -> bool {
        matches!(
            self.ended.recv_timeout(limit),
            Err(mpsc::RecvTimeoutError::Disconnected)
        )
    }

    /// Cancels the current check at its next problem boundary, ends the thread and waits up
    /// to `limit` for it. A single blocked file operation cannot be interrupted: after
    /// `limit` stop reports `TimedOut` and the thread retains its Workspace slot.
    pub(super) fn stop(mut self, limit: Duration) -> io::Result<()> {
        self.request_stop();
        match self.ended.recv_timeout(limit) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(handle) = self.handle.take() {
                    // A panic has already been reported as a lost verdict.
                    let _ = handle.join();
                }
                Ok(())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.handle = None;
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "contest-level sample check did not stop",
                ))
            }
        }
    }
    fn request_stop(&mut self) {
        {
            let mut pending = self
                .jobs
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.shutdown.store(true, Ordering::Release);
            pending.clear();
            self.jobs.ready.notify_one();
        }
        // Unblock the worker if it is waiting to send a verdict into a full channel.
        self.verdicts = None;
    }
}

impl Drop for SampleVerifier {
    fn drop(&mut self) {
        // Detached: `stop` is the bounded wait.
        self.request_stop();
    }
}

pub(super) fn cancelled_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "contest-level sample check cancelled",
    )
}
