use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::RunnerConfig;
use crate::language::Language;
use crate::model::Contest;
use crate::safe_file::WatchedFileStamp;
use crate::source_name::SourceName;
use crate::tui::debugged_source::DebuggedSource;
use crate::tui::message::WorkspaceSavePermit;
use crate::tui::message::{Message, RunGeneration, RunResults, RunTarget, RunWorkerCommand};
use crate::watcher::{
    self, WatchInterests, WorkspaceBatch, WorkspaceFileWatcher, WorkspaceRegistration,
};
use crate::workspace::batch::BatchWorkspace;
use crate::workspace::diagnosis::{WatchSamples, diagnose_watch_contest};
use crate::workspace::update_cancellation::UpdateCancellation;
use crate::workspace::{self, ExplicitContestRoute, PhysicalDirectoryIdentity, WatchManifestStamp};

use super::attempt_executor::RunContext;
use super::watch_source::build_watched_sources;
use super::watch_tui::combine_primary_and_cleanup_results;
use super::watch_worker::RunWorker;

#[cfg(target_os = "macos")]
mod macos;
mod verifier;

#[cfg(test)]
use verifier::VerificationHook;
use verifier::{Job, SampleVerifier, Submit, Taken, Verdict};

const POLL: Duration = Duration::from_millis(20);
const MANIFEST_POLL: Duration = Duration::from_secs(1);
const RECONCILE_INTERVAL: Duration = Duration::from_secs(15);
const SOURCE_SLICE_TIME: Duration = Duration::from_millis(2);
const SOURCE_SLICE_CANDIDATES: usize = 24;
/// Background initialization work per turn: indexing one contest or reading baselines.
const INIT_SLICE_TIME: Duration = Duration::from_millis(2);
const INIT_SLICE_ITEMS: usize = 24;
const PRIORITY_INDEX_SLICE_ITEMS: usize = 4;
const MAX_WAITING_SAVES: usize = 1024;
const MAX_WAITING_SAVE_BYTES: usize = 4 * 1024 * 1024;
const ADMISSION_SLICE_ITEMS: usize = 24;
const ADMISSION_SLICE_TIME: Duration = Duration::from_millis(2);
/// Upper bound on waiting for the notify backend to close the handles of a stopped watcher.
#[cfg(not(target_os = "macos"))]
const RELEASE_LIMIT: Duration = Duration::from_secs(5);
/// Upper bound on waiting for the sample verifier to end at stop. The current check is
/// cancelled at its next problem boundary.
const VERIFIER_STOP_LIMIT: Duration = Duration::from_secs(5);

// Only one Workspace watch can run in this process. The notify handler, release helper
// and verifier share this lifetime even when all UI owners have gone away.
#[derive(Default)]
pub(super) struct WorkspaceWatchSlot(Mutex<Weak<()>>);

impl WorkspaceWatchSlot {
    pub(super) fn reserve(&self) -> io::Result<Arc<()>> {
        let mut lifetime = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if lifetime.upgrade().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Previous Workspace watch is still stopping; retry Open after it exits",
            ));
        }
        let reserved = Arc::new(());
        *lifetime = Arc::downgrade(&reserved);
        Ok(reserved)
    }
}

#[cfg(not(test))]
static WORKSPACE_WATCH_SLOT: WorkspaceWatchSlot = WorkspaceWatchSlot(Mutex::new(Weak::new()));

/// The slot a Workspace runtime reserves from. Production always uses the single
/// process-wide slot. Test builds give each runtime its own slot, as if each test ran in
/// its own process, while the reservation and lifetime sharing stay the production code.
#[derive(Clone, Copy)]
pub(super) struct WatchSlotRef(&'static WorkspaceWatchSlot);

impl Default for WatchSlotRef {
    fn default() -> Self {
        #[cfg(not(test))]
        return Self(&WORKSPACE_WATCH_SLOT);
        #[cfg(test)]
        return Self(Box::leak(Box::default()));
    }
}

impl std::ops::Deref for WatchSlotRef {
    type Target = WorkspaceWatchSlot;

    fn deref(&self) -> &WorkspaceWatchSlot {
        self.0
    }
}

pub(super) struct WorkspaceWatcher {
    stop: Arc<AtomicBool>,
    commands: mpsc::SyncSender<Command>,
    handle: Option<JoinHandle<io::Result<()>>>,
    status: Arc<Mutex<WatchStatus>>,
    config: RunnerConfig,
}

#[derive(Clone, Default)]
pub(super) struct WatchStatus {
    pub(super) indexed: usize,
    pub(super) registered: usize,
    pub(super) peak_paths: usize,
    /// Saves admitted to the run worker.
    pub(super) accepted: u64,
    /// The last save sequence handed out. A save reserves its sequence in processing order
    /// before its contest's sample check, and is admitted later with it, or never (a failed
    /// check). This is the fence for a manual switch and for a resumed session.
    pub(super) reserved: u64,
    pub(super) latest_save: Option<SaveReceipt>,
    latest_notification: Option<SaveReceipt>,
    pending_notification: Option<SaveReceipt>,
    pub(super) warning: Option<String>,
    /// Ready and known contests while the initial background initialization runs.
    pub(super) initialization: Option<(usize, usize)>,
}

/// Save order is independent of attempt admission, cancellation and requeue.
#[derive(Clone)]
pub(super) struct SaveReceipt {
    pub(super) sequence: u64,
    pub(super) target: RunTarget,
    /// The saved source. The index knows primary sources only in this phase.
    pub(super) name: SourceName,
    pub(super) path: PathBuf,
    pub(super) origin: SaveOrigin,
    pub(super) context: Arc<RunContext>,
    pub(super) results: RunResults,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveOrigin {
    Notification,
    Reconciliation,
}

#[derive(Clone)]
pub(super) struct SaveReceipts(Arc<Mutex<WatchStatus>>);

impl SaveReceipts {
    /// Every save processed so far has a sequence at or below this, whether it is admitted
    /// already or still waits for its contest's sample check.
    pub(super) fn accepted_sequence(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reserved
    }

    // The pending notification also makes an earlier prepared view ineligible while a batch
    // is still being admitted. A manual switch can still fence every accepted sequence.
    pub(super) fn latest_after(&self, sequence: u64) -> (Option<SaveReceipt>, bool) {
        let status = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if status
            .pending_notification
            .as_ref()
            .is_some_and(|save| save.sequence > sequence)
        {
            (None, true)
        } else {
            (
                status
                    .latest_notification
                    .as_ref()
                    .filter(|save| save.sequence > sequence)
                    .cloned(),
                false,
            )
        }
    }

    /// `(ready, total)` contests until the first background initialization completes.
    pub(super) fn initialization(&self) -> Option<(usize, usize)> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .initialization
    }

    pub(super) fn is_current(&self, sequence: u64) -> bool {
        let status = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        status.pending_notification.is_none()
            && status
                .latest_notification
                .as_ref()
                .is_some_and(|save| save.sequence == sequence)
    }

    /// The admission state a test was waiting on, for its failure message.
    #[cfg(test)]
    pub(super) fn describe_for_test(&self) -> String {
        let status = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let describe = |save: &Option<SaveReceipt>| {
            save.as_ref().map_or_else(
                || "none".to_owned(),
                |save| {
                    format!(
                        "#{} {} {:?}",
                        save.sequence,
                        save.target.scope.contest_id(),
                        save.origin
                    )
                },
            )
        };
        format!(
            "accepted={}, reserved={}, latest save={}, latest notification={}, pending notification={}, warning={:?}",
            status.accepted,
            status.reserved,
            describe(&status.latest_save),
            describe(&status.latest_notification),
            describe(&status.pending_notification),
            status.warning,
        )
    }
}

type RunRegistration = (RunGeneration, RunResults);

/// A registration for a view. `resumed_through` is set when the open ended a Home
/// suspension: saves accepted through it belong to an earlier execution session.
pub(super) struct Attached {
    pub(super) registration: RunRegistration,
    pub(super) resumed_through: Option<u64>,
}

enum Command {
    Open {
        destination: PathBuf,
        contest: Contest,
        reply: mpsc::Sender<io::Result<Attached>>,
    },
    Suspend(mpsc::Sender<io::Result<()>>),
    Pause {
        id: String,
        reply: mpsc::Sender<io::Result<()>>,
    },
    Resume {
        id: String,
        reply: mpsc::Sender<io::Result<()>>,
    },
    /// A sample verdict is ready. Only wakes the thread; verdicts have their own channel.
    Wake,
    #[cfg(test)]
    Reconcile {
        rescan: bool,
        reply: mpsc::Sender<io::Result<()>>,
    },
    #[cfg(test)]
    DropNotifications(mpsc::Sender<io::Result<()>>),
    #[cfg(test)]
    SourceBatch(Vec<PathBuf>, mpsc::Sender<io::Result<()>>),
    #[cfg(test)]
    Isolate(mpsc::Sender<io::Result<()>>),
    #[cfg(test)]
    SetProbe(PathBuf, mpsc::Sender<io::Result<()>>),
    #[cfg(test)]
    Settled(mpsc::Sender<io::Result<bool>>),
    #[cfg(test)]
    Recover(mpsc::Sender<io::Result<()>>),
    #[cfg(test)]
    Initialized(mpsc::Sender<io::Result<bool>>),
    /// `(waiting saves, checks in progress)`.
    #[cfg(test)]
    Admissions(mpsc::Sender<io::Result<(usize, usize)>>),
}

impl WorkspaceWatcher {
    pub(super) fn start(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        debugged: DebuggedSource,
        slot: &WorkspaceWatchSlot,
    ) -> io::Result<Self> {
        let lifetime = slot.reserve()?;
        Self::start_with(root, config, worker, lifetime, move |index| {
            index.debugged = debugged;
        })
    }

    pub(super) fn ensure_available(slot: &WorkspaceWatchSlot) -> io::Result<()> {
        drop(slot.reserve()?);
        Ok(())
    }

    /// `start` from `slot` with a shortened verifier stop limit and a hook before each
    /// contest-level sample check, to drive a stop past its deadline.
    #[cfg(test)]
    pub(super) fn start_in_slot_with_verifier_for_test(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        slot: &WorkspaceWatchSlot,
        verifier_stop_limit: Duration,
        hook: impl Fn(&str, &dyn Fn() -> bool) -> io::Result<()> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::start_with(root, config, worker, slot.reserve()?, move |index| {
            index.verifier_stop_limit = verifier_stop_limit;
            index.verification_hook = Some(Arc::new(hook));
        })
    }

    /// `start` with a hook before each contest-level sample check on the verifier thread.
    #[cfg(test)]
    pub(super) fn start_with_verification_hook_for_test(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        hook: Arc<VerificationHook>,
    ) -> io::Result<Self> {
        Self::start_with(root, config, worker, Arc::new(()), move |index| {
            index.verification_hook = Some(hook);
        })
    }

    /// `start` with a hook at each startup point of the initial reconciliation.
    #[cfg(test)]
    pub(super) fn start_with_startup_hook_for_test(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        hook: Box<StartupHook>,
    ) -> io::Result<Self> {
        Self::start_with(root, config, worker, Arc::new(()), move |index| {
            index.startup_hook = Some(hook);
        })
    }

    fn start_with(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        lifetime: Arc<()>,
        configure: impl FnOnce(&mut WatchIndex) + Send + 'static,
    ) -> io::Result<Self> {
        let root = std::path::absolute(root)?;
        let root_identity = workspace::contest_directory_identity(&root)?;
        let file_watcher = WorkspaceFileWatcher::new_tracked(lifetime)?;
        let watcher_config = config.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(WatchStatus::default()));
        let (commands, inbox) = mpsc::sync_channel(8);
        let wake = commands.clone();
        let (ready, started) = mpsc::channel();
        let thread_stop = stop.clone();
        let thread_status = status.clone();
        let handle = thread::Builder::new()
            .name("atc-workspace-watch".into())
            .spawn(move || {
                let mut index = WatchIndex::new(
                    root,
                    root_identity,
                    config,
                    worker,
                    file_watcher,
                    thread_stop,
                    thread_status,
                );
                index.wake = Some(wake);
                configure(&mut index);
                // Ready after discovery and the directory registrations. Contests are indexed
                // in the background, the opened one first (`attach`).
                let initial = index.initialize();
                let _ = ready.send(
                    initial
                        .as_ref()
                        .copied()
                        .map_err(|error| io::Error::new(error.kind(), error.to_string())),
                );
                let result = initial.and_then(|()| index.run(&inbox));
                let cleanup = index.retire_all();
                let verifier = index.stop_verifier();
                let released = index.release_registrations();
                combine_primary_and_cleanup_results(
                    result,
                    [
                        ("Execution scope retirement", cleanup),
                        ("Sample verifier shutdown", verifier),
                        ("Notify backend shutdown", released),
                    ],
                )
            })?;
        let mut watcher = Self {
            stop,
            commands,
            handle: Some(handle),
            status,
            config: watcher_config,
        };
        if let Err(error) = started
            .recv()
            .map_err(|_| closed())
            .and_then(|result| result)
        {
            return watcher.join().and(Err(error));
        }
        Ok(watcher)
    }

    pub(super) fn saves(&self) -> SaveReceipts {
        SaveReceipts(self.status.clone())
    }

    /// Registers a view of `contest`. If the watcher is suspended for Workspace Home, the
    /// open first absorbs every callback already received and then resumes admission.
    pub(super) fn attach_view(
        &self,
        destination: &Path,
        contest: &Contest,
    ) -> io::Result<Attached> {
        self.request(|reply| Command::Open {
            destination: destination.to_path_buf(),
            contest: contest.clone(),
            reply,
        })
    }

    #[cfg(test)]
    pub(super) fn attach_registration(
        &self,
        destination: &Path,
        contest: &Contest,
    ) -> io::Result<RunRegistration> {
        self.attach_view(destination, contest)
            .map(|attached| attached.registration)
    }

    /// Workspace Home: stops admitting saves, ends the current execution session (active
    /// attempts are cancelled and joined, queued work and results are discarded) and
    /// renews every generation. Registrations, the index and the baselines are kept, and
    /// saves are absorbed into the baselines until the next open.
    pub(super) fn suspend(&self) -> io::Result<()> {
        self.request(Command::Suspend)
    }

    /// The thread has ended, by stop or failure. A finished watcher must not be reused.
    pub(super) fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(super) fn config(&self) -> &RunnerConfig {
        &self.config
    }

    /// The watcher thread. A new thread means a new initialization.
    #[cfg(test)]
    pub(super) fn thread_id_for_test(&self) -> thread::ThreadId {
        self.handle.as_ref().unwrap().thread().id()
    }

    pub(super) fn pause(&self, id: &str) -> io::Result<()> {
        self.request(|reply| Command::Pause {
            id: id.to_owned(),
            reply,
        })
    }

    pub(super) fn resume(&self, id: &str) -> io::Result<()> {
        self.request(|reply| Command::Resume {
            id: id.to_owned(),
            reply,
        })
    }

    #[cfg(test)]
    pub(super) fn reconcile(&self, rescan: bool) -> io::Result<()> {
        self.request(|reply| Command::Reconcile { rescan, reply })
    }

    /// Detaches native delivery and cancels pending fingerprint passes, so that a test
    /// alone decides how each later write is admitted. A reconciliation that changes
    /// registrations attaches the backend again.
    #[cfg(test)]
    pub(super) fn isolate_from_backend(&self) -> io::Result<()> {
        self.request(Command::Isolate)
    }

    /// Requests a fingerprint pass without reconciling, which would attach an isolated
    /// backend again.
    #[cfg(test)]
    pub(super) fn recover_for_test(&self) -> io::Result<()> {
        self.request(Command::Recover)
    }

    /// Runs one existing source through the production notification batch, and returns
    /// after its admission, including the sample checks it waited for.
    #[cfg(test)]
    pub(super) fn notify_for_test(&self, source: &Path) -> io::Result<()> {
        self.notify_unsettled_for_test(source)?;
        self.settle_admissions_for_test()
    }

    /// One production batch of observed paths, then the sample checks its saves wait for.
    #[cfg(test)]
    fn source_batch_for_test(&self, paths: Vec<PathBuf>) -> io::Result<()> {
        self.request(|reply| Command::SourceBatch(paths, reply))?;
        self.settle_admissions_for_test()
    }

    /// Waits until no save waits for a sample check.
    #[cfg(test)]
    pub(super) fn settle_admissions_for_test(&self) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.admissions_for_test()?.0 != 0 {
            assert!(
                Instant::now() < deadline,
                "saves still wait for their sample checks: {}",
                self.saves().describe_for_test()
            );
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    /// `notify_for_test` without waiting for sample checks: returns after the save is
    /// admitted or has reserved its place.
    #[cfg(test)]
    pub(super) fn notify_unsettled_for_test(&self, source: &Path) -> io::Result<()> {
        let directory = watcher::watch_directory(source.parent().expect("source has a parent"))?;
        let observed = directory.join(source.file_name().expect("source has a name"));
        self.request(|reply| Command::SourceBatch(vec![observed], reply))
    }

    /// `(saves waiting for a sample check, checks in progress)`.
    #[cfg(test)]
    pub(super) fn admissions_for_test(&self) -> io::Result<(usize, usize)> {
        self.request(Command::Admissions)
    }

    /// Waits until the native stream delivers and no registration or fingerprint work
    /// remains. Before this, a pass can admit a write ahead of its delayed notification.
    #[cfg(test)]
    pub(super) fn settle_native_for_test(&self, root: &Path) -> io::Result<()> {
        use std::sync::atomic::AtomicU64;
        static NEXT_PROBE: AtomicU64 = AtomicU64::new(0);
        let probe = watcher::watch_directory(root)?.join(format!(
            "{}-{}",
            watcher::PROBE_NAME_FOR_TEST,
            NEXT_PROBE.fetch_add(1, Ordering::Relaxed)
        ));
        self.request(|reply| Command::SetProbe(probe.clone(), reply))?;
        std::fs::write(probe, "probe")?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.request(Command::Settled)? {
            assert!(
                Instant::now() < deadline,
                "native Workspace watch did not settle: {}",
                self.saves().describe_for_test()
            );
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// Waits until every known contest is indexed and has its baselines.
    #[cfg(test)]
    pub(super) fn wait_initialized_for_test(&self) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.request(Command::Initialized)? {
            assert!(
                Instant::now() < deadline,
                "Workspace watch initialization did not complete"
            );
            thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn request<T>(
        &self,
        command: impl FnOnce(mpsc::Sender<io::Result<T>>) -> Command,
    ) -> io::Result<T> {
        let (reply, result) = mpsc::channel();
        self.commands.send(command(reply)).map_err(|_| closed())?;
        result.recv().map_err(|_| closed())?
    }

    #[cfg(test)]
    pub(super) fn status(&self) -> WatchStatus {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(super) fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub(super) fn stop(mut self) -> io::Result<()> {
        self.request_stop();
        self.join()
    }

    fn join(&mut self) -> io::Result<()> {
        self.handle.take().map_or(Ok(()), |handle| {
            handle
                .join()
                .map_err(|_| io::Error::other("Workspace watcher panicked"))?
        })
    }
}

impl Drop for WorkspaceWatcher {
    fn drop(&mut self) {
        self.request_stop();
        let _ = self.join();
    }
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "Workspace watcher is stopped")
}

struct WatchIndex {
    root: PathBuf,
    root_identity: PhysicalDirectoryIdentity,
    config: RunnerConfig,
    worker: Arc<RunWorker>,
    /// Told every change of a source that can be read, whatever becomes of its test.
    debugged: DebuggedSource,
    file_watcher: WorkspaceFileWatcher,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<WatchStatus>>,
    contests: BTreeMap<String, WatchedContest>,
    sources: BTreeMap<PathBuf, SourceEntry>,
    installed: BTreeMap<PathBuf, WorkspaceRegistration>,
    #[cfg(target_os = "macos")]
    macos_registrations: macos::Registrations,
    manifests: HashMap<PathBuf, Option<WatchManifestStamp>>,
    paused: HashSet<String>,
    /// Workspace Home: saves update the baselines and are never run or offered to a view.
    suspended: bool,
    /// Diagnostics of the latest reconciliation and of later indexing, republished with
    /// sample warnings.
    diagnostics: Diagnostics,
    /// Contests whose deferred sample check failed on their latest use.
    sample_warnings: BTreeMap<String, String>,
    next_epoch: u64,
    retry: bool,
    topology_dirty: bool,
    recovery: Option<SourcePass>,
    // Rescan and backend gaps provide no affected paths. Coalesce them into one
    // follow-up pass over the live index without resetting the current cursor.
    recovery_requested: bool,
    /// Routes found by the latest reconciliation whose contest is not indexed yet. Windows
    /// and Linux register their directories before indexing, see `index_pending`.
    pending: BTreeMap<String, PendingContest>,
    /// Indexed sources whose baseline is not taken yet, in indexing order.
    unstamped: VecDeque<PathBuf>,
    /// The initial background initialization has not completed. Only this one is reported.
    initializing: bool,
    /// Contests were indexed since the status was last published.
    indexed_unpublished: bool,
    /// Saves processed while an earlier save waits for its contest's sample check, or that
    /// wait themselves, in processing order. Each is admitted, rejected or dropped in this
    /// order; none is published before it is admitted.
    admissions: VecDeque<Admission>,
    admission_bytes: usize,
    admission_overflow: bool,
    more_admissions: bool,
    immediate_remaining: usize,
    #[cfg(test)]
    admission_limit: usize,
    #[cfg(test)]
    verifier_stop_limit: Duration,
    #[cfg(all(test, not(target_os = "macos")))]
    release_limit: Duration,
    next_admission: u64,
    next_token: u64,
    /// Started on the first sample check that a save waits for.
    verifier: Option<SampleVerifier>,
    /// The most recent inbox invalidation incorporated into the current sample states.
    sample_version: u64,
    /// Wakes `run` when a verdict is ready. `None` in tests that drive the index directly.
    wake: Option<mpsc::SyncSender<Command>>,
    /// A wake is in the command channel.
    waking: Arc<AtomicBool>,
    #[cfg(test)]
    verification_hook: Option<Arc<VerificationHook>>,
    #[cfg(test)]
    fail_verifier_spawn: bool,
    #[cfg(test)]
    before_admit: Option<Box<BeforeAdmitHook>>,
    #[cfg(test)]
    verdict_hook: Option<Box<VerdictHook>>,
    #[cfg(test)]
    startup_hook: Option<Box<StartupHook>>,
    #[cfg(all(test, not(target_os = "macos")))]
    refused_registrations: HashSet<PathBuf>,
}

/// Points of a reconciliation at which a test can change files or notifications.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(super) enum StartupPoint<'a> {
    /// Directory registrations are updated and no baseline is taken yet. FSEvents takes
    /// the baselines first and does not reach this point.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Registered,
    /// This source's baseline is about to be read.
    Baseline(&'a Path),
    /// Every new source has its baseline.
    BaselineTaken,
}

#[cfg(test)]
pub(super) type StartupHook = dyn FnMut(StartupPoint<'_>, &WorkspaceFileWatcher) + Send;

/// A notification that arrives now.
#[cfg(test)]
fn notified_path(path: PathBuf, epoch: u64) -> watcher::NotifiedPath {
    watcher::NotifiedPath {
        path,
        epoch,
        detected_at: Instant::now(),
    }
}

#[cfg(test)]
type BeforeAdmitHook = dyn FnOnce(&WorkspaceFileWatcher) + Send;

/// Runs as a verdict starts to be applied, after the admission slice has begun.
#[cfg(test)]
type VerdictHook = dyn FnMut() + Send;

struct PendingContest {
    route: ExplicitContestRoute,
    /// The backend spelling of the contest directory.
    directory: PathBuf,
}

struct SourcePass {
    after: Option<PathBuf>,
    through: PathBuf,
    through_epoch: u64,
}

#[derive(Clone, Copy)]
enum SourceEvent {
    /// A callback, first received at this time.
    Notification(Instant),
    Recovery,
}

struct WatchedContest {
    context: Arc<RunContext>,
    results: RunResults,
    epoch: u64,
    #[cfg(target_os = "macos")]
    directory: PathBuf,
    #[cfg(target_os = "macos")]
    registration: WorkspaceRegistration,
    /// Registration does not read sample files. The contest-level sample check runs on
    /// first use of this generation and only a pass is cached. A new generation (Refresh,
    /// Migrate, manifest or route change) starts unverified, and so does every contest
    /// after a topology notification, which covers replacing or removing `tests`.
    samples: SampleCheck,
}

/// The contest-level sample check of one generation.
enum SampleCheck {
    Unverified,
    /// On the verifier thread. Only a verdict with this token applies; invalidation replaces
    /// the state and cancels the job. Saves reserved through `through` wait for it.
    Verifying {
        token: u64,
        cancel: Arc<AtomicBool>,
        through: u64,
    },
    Verified(Option<PhysicalDirectoryIdentity>),
}

impl WatchedContest {
    fn samples_verified(&self) -> bool {
        matches!(self.samples, SampleCheck::Verified(_))
    }

    /// Forgets a pass and makes the verdict of a check in progress inapplicable.
    fn invalidate_samples(&mut self) {
        if let SampleCheck::Verifying { cancel, .. } = &self.samples {
            cancel.store(true, Ordering::Release);
        }
        self.samples = SampleCheck::Unverified;
    }
}

/// A save that waits for its turn. Its fingerprint is already consumed, like that of an
/// admitted save, so a late callback for the same write is deduplicated as before.
struct Admission {
    serial: u64,
    path: PathBuf,
    epoch: u64,
    notified: bool,
    /// When the save was first noticed, before this wait.
    detected_at: Instant,
    /// Reserved for an existing source. A removal takes no sequence, as before.
    sequence: Option<u64>,
}

impl Admission {
    fn estimated_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.path.capacity()
    }
}

struct SourceEntry {
    path: PathBuf,
    target: RunTarget,
    /// The explicit primary source this entry watches.
    name: SourceName,
    epoch: u64,
    stamp: Option<WatchedFileStamp>,
    require_new_write: bool,
    /// Last save refused at capacity, including a known removal (`Some(None)`).
    /// A Home transition absorbs this already-observed write without reading the disk.
    overflow_stamp: Option<Option<WatchedFileStamp>>,
    /// The latest notification of a write that is not consumed yet, because the file could
    /// not be read, its route did not check out, or the save was refused at capacity. Only
    /// the pass that recovers this write uses it; a new notification has its own time.
    unconsumed_since: Option<Instant>,
    /// Indexed and its baseline not taken yet. A notification admits a write like one between
    /// registration and baseline. A fingerprint pass skips it: its baseline is the start state.
    baseline_pending: bool,
}

impl WatchIndex {
    fn new(
        root: PathBuf,
        root_identity: PhysicalDirectoryIdentity,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        file_watcher: WorkspaceFileWatcher,
        stop: Arc<AtomicBool>,
        status: Arc<Mutex<WatchStatus>>,
    ) -> Self {
        Self {
            root,
            root_identity,
            config,
            worker,
            file_watcher,
            stop,
            status,
            contests: BTreeMap::new(),
            sources: BTreeMap::new(),
            installed: BTreeMap::new(),
            #[cfg(target_os = "macos")]
            macos_registrations: macos::Registrations::default(),
            manifests: HashMap::new(),
            paused: HashSet::new(),
            suspended: false,
            diagnostics: Diagnostics::default(),
            sample_warnings: BTreeMap::new(),
            next_epoch: 0,
            retry: false,
            topology_dirty: false,
            recovery: None,
            recovery_requested: false,
            pending: BTreeMap::new(),
            unstamped: VecDeque::new(),
            initializing: false,
            indexed_unpublished: false,
            admissions: VecDeque::new(),
            admission_bytes: 0,
            admission_overflow: false,
            more_admissions: false,
            immediate_remaining: ADMISSION_SLICE_ITEMS,
            #[cfg(test)]
            admission_limit: MAX_WAITING_SAVES,
            #[cfg(test)]
            verifier_stop_limit: VERIFIER_STOP_LIMIT,
            #[cfg(all(test, not(target_os = "macos")))]
            release_limit: RELEASE_LIMIT,
            next_admission: 0,
            next_token: 0,
            verifier: None,
            sample_version: 0,
            debugged: DebuggedSource::default(),
            wake: None,
            waking: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            verification_hook: None,
            #[cfg(test)]
            fail_verifier_spawn: false,
            #[cfg(test)]
            before_admit: None,
            #[cfg(test)]
            verdict_hook: None,
            #[cfg(test)]
            startup_hook: None,
            #[cfg(all(test, not(target_os = "macos")))]
            refused_registrations: HashSet::new(),
        }
    }

    /// Discovery, ownership and route checks for the whole Workspace and the directory
    /// registrations. Contests are indexed later by `advance_initialization`, or first by an
    /// open (`attach`).
    fn initialize(&mut self) -> io::Result<()> {
        self.reconcile(None)?;
        self.initializing = self.has_init_work();
        self.publish_progress();
        #[cfg(test)]
        if !self.initializing {
            self.startup_hook = None;
        }
        #[cfg(target_os = "macos")]
        if self.installed.is_empty() {
            let status = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Err(io::Error::other(status.warning.clone().unwrap_or_else(
                || "No FSEvents registration could be started".into(),
            )));
        }
        // Each baseline is read after its directory registration returned, so a later write
        // reaches the inbox and runs as an ordinary notification. A write before the baseline
        // is part of the starting state, as before. A lost notification after the baseline is
        // recovered by the periodic pass, the same as during normal operation.
        #[cfg(not(target_os = "macos"))]
        {
            self.recovery_requested = false;
        }
        Ok(())
    }

    fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.worker.is_stopping()
    }

    fn run(&mut self, inbox: &mpsc::Receiver<Command>) -> io::Result<()> {
        let mut periodic = Instant::now() + RECONCILE_INTERVAL;
        let mut manifest_poll = Instant::now() + MANIFEST_POLL;
        let mut command = None;
        while !self.is_stopping() {
            if command.is_none() {
                match inbox.try_recv() {
                    Ok(next) => command = Some(next),
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            }
            self.run_turn(command.take(), &mut periodic, &mut manifest_poll)?;
            if !self.has_recovery_work()
                && !self.has_init_work()
                && !self.topology_dirty
                && !self.more_admissions
                && !self.is_stopping()
            {
                match inbox.recv_timeout(POLL) {
                    Ok(next) => command = Some(next),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        Ok(())
    }

    fn run_turn(
        &mut self,
        command: Option<Command>,
        periodic: &mut Instant,
        manifest_poll: &mut Instant,
    ) -> io::Result<()> {
        if self.is_stopping() {
            return Ok(());
        }
        self.immediate_remaining = ADMISSION_SLICE_ITEMS;
        self.more_admissions = false;
        // One command per turn leaves time for ready notifications and for recovery
        // even with a continuously full command channel.
        if let Some(command) = command {
            self.handle(command);
        }
        if self.is_stopping() {
            return Ok(());
        }
        // Saves whose sample check has completed are admitted before later batches, which
        // queue behind any save still waiting.
        self.more_admissions = self.advance_admissions()?;
        // Held callbacks keep their arrival order only if their contests are indexed before
        // the batch that follows them is taken.
        self.index_notified();
        if let Some(batch) = self.file_watcher.take_ready() {
            self.process(batch)?;
        }
        if self.is_stopping() {
            return Ok(());
        }
        let now = Instant::now();
        if now >= *periodic {
            self.reconcile(None)?;
            self.recovery_requested |= !self.file_watcher.recovery_pending();
            *periodic = Instant::now() + RECONCILE_INTERVAL;
            *manifest_poll = Instant::now() + MANIFEST_POLL;
        } else if self.topology_dirty {
            self.reconcile(None)?;
        } else if now >= *manifest_poll {
            if self
                .manifests
                .iter()
                .any(|(path, old)| workspace::watch_manifest_stamp(path) != *old)
            {
                self.reconcile(None)?;
            }
            *manifest_poll = Instant::now() + MANIFEST_POLL;
        }
        #[cfg(target_os = "macos")]
        if self.macos_registrations.retry_due(Instant::now())
            && self.sync_macos_registrations(None)?
        {
            self.publish_status();
        }
        self.advance_initialization()?;
        self.advance_recovery(SourceEvent::Recovery)?;
        self.more_admissions |= self.advance_admissions()?;
        Ok(())
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Open {
                destination,
                contest,
                reply,
            } => {
                let _ = reply.send(self.attach(&destination, &contest));
            }
            Command::Suspend(reply) => {
                let _ = reply.send(self.suspend());
            }
            Command::Pause { id, reply } => {
                self.paused.insert(id.clone());
                let _ = reply.send(self.retire(&id).and_then(|()| self.reconcile(None)));
            }
            Command::Resume { id, reply } => {
                self.paused.remove(&id);
                let _ = reply.send(self.reconcile(None));
            }
            Command::Wake => self.waking.store(false, Ordering::Release),
            #[cfg(test)]
            Command::Reconcile { rescan, reply } => {
                let result = self.reconcile(None);
                // As the turns that follow would, index what the reconciliation found.
                if result.is_ok() {
                    self.complete_initialization();
                }
                self.recovery_requested |= rescan && result.is_ok();
                let _ = reply.send(result);
            }
            #[cfg(test)]
            Command::DropNotifications(reply) => {
                self.file_watcher.drop_notifications();
                let _ = reply.send(Ok(()));
            }
            #[cfg(test)]
            Command::SourceBatch(paths, reply) => {
                let paths = paths
                    .into_iter()
                    .map(|path| {
                        let epoch = self.sources[&path].epoch;
                        notified_path(path, epoch)
                    })
                    .collect();
                let _ = reply.send(self.process(WorkspaceBatch {
                    paths,
                    reconcile: false,
                    rescan: false,
                    synthetic: true,
                    recover: false,
                    error: None,
                    peak_paths: 0,
                }));
            }
            #[cfg(test)]
            Command::Isolate(reply) => {
                self.file_watcher.drop_notifications();
                self.file_watcher.isolate_callbacks_for_test();
                self.recovery = None;
                self.recovery_requested = false;
                self.topology_dirty = false;
                let _ = reply.send(Ok(()));
            }
            #[cfg(test)]
            Command::Recover(reply) => {
                self.recovery_requested = true;
                let _ = reply.send(Ok(()));
            }
            #[cfg(test)]
            Command::SetProbe(path, reply) => {
                self.file_watcher.set_probe_for_test(path);
                let _ = reply.send(Ok(()));
            }
            #[cfg(test)]
            Command::Settled(reply) => {
                let _ = reply.send(Ok(self.file_watcher.probe_drained_for_test()
                    && !self.has_recovery_work()
                    && !self.has_init_work()
                    && !self.topology_dirty
                    && self.admissions.is_empty()));
            }
            #[cfg(test)]
            Command::Initialized(reply) => {
                let _ = reply.send(Ok(!self.has_init_work()));
            }
            #[cfg(test)]
            Command::Admissions(reply) => {
                let checking = self
                    .contests
                    .values()
                    .filter(|contest| matches!(contest.samples, SampleCheck::Verifying { .. }))
                    .count();
                let _ = reply.send(Ok((self.admissions.len(), checking)));
            }
        }
    }

    fn attach(&mut self, destination: &Path, contest: &Contest) -> io::Result<Attached> {
        let registration = self
            .prepare_and_open(destination, contest)
            .or_else(|error| {
                if cfg!(target_os = "macos") && error.kind() == io::ErrorKind::WouldBlock {
                    return Err(error);
                }
                self.reconcile(None)?;
                self.prepare_and_open(destination, contest)
            })?;
        let resumed_through = if self.suspended {
            // All callbacks recorded before this cut stay on the Home side. Indexing and
            // filesystem reads for absorption happen after releasing the callback lock.
            let (batch, held) = self.file_watcher.take_before_resume();
            if let Some(batch) = batch {
                self.process(batch)?;
            }
            self.absorb_early(held)?;
            if !self
                .contests
                .get(&contest.contest_id)
                .is_some_and(|current| current.context.generation.scope() == registration.0.scope())
            {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "contest changed while resuming Workspace watch",
                ));
            }
            #[cfg(target_os = "macos")]
            self.ensure_macos_ready(&contest.contest_id)?;
            Some(
                self.status
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .reserved,
            )
        } else {
            None
        };
        self.suspended = false;
        Ok(Attached {
            registration,
            resumed_through,
        })
    }

    fn absorb_early(
        &mut self,
        held: HashMap<PathBuf, crate::watcher::HeldNotification>,
    ) -> io::Result<()> {
        // A path captured while unindexed belongs only to that pending directory.
        // Callbacks arriving during this indexing remain in the live inbox.
        let mut directories = HashSet::new();
        for (path, notification) in &held {
            let Some(parent) = path.parent() else {
                continue;
            };
            if directories.insert(parent)
                && let Some((id, _)) = self.pending.iter().find(|(_, pending)| {
                    pending.directory == parent
                        && pending.route.destination_identity() == &notification.directory
                })
            {
                let id = id.clone();
                self.index_pending(&id);
            }
            let Some((epoch, contest)) = self.sources.get(path).and_then(|source| {
                self.contests
                    .get(source.target.scope.contest_id())
                    .map(|contest| (source.epoch, contest))
            }) else {
                continue;
            };
            if self
                .installed
                .get(parent)
                .is_some_and(|registration| registration.identity == notification.directory)
                && contest.epoch == epoch
            {
                let event = SourceEvent::Notification(notification.detected_at);
                self.source_event(path, epoch, event, &mut HashMap::new())?;
            }
        }
        Ok(())
    }

    fn synchronize_sample_checks(&mut self) {
        let version = self.file_watcher.sample_version();
        if self.sample_version != version {
            self.sample_version = version;
            for contest in self.contests.values_mut() {
                contest.invalidate_samples();
            }
            self.discard_cancelled_checks();
        }
    }

    fn discard_cancelled_checks(&self) {
        if let Some(verifier) = &self.verifier {
            verifier.discard_cancelled();
        }
    }

    fn suspend(&mut self) -> io::Result<()> {
        // Every later batch, pass and reconciliation runs on this thread after this
        // assignment, so nothing more is admitted. Admitted work is retired below.
        self.suspended = true;
        {
            let mut status = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            status.latest_save = None;
            status.latest_notification = None;
            status.pending_notification = None;
        }
        // Saves still waiting for a sample check belong to the ending session, like queued
        // runs: they are absorbed. Their fingerprints are consumed; a late callback for the
        // same write after the next open is deduplicated.
        for admission in std::mem::take(&mut self.admissions) {
            if let Some(source) = self
                .sources
                .get_mut(&admission.path)
                .filter(|source| source.epoch == admission.epoch)
            {
                source.require_new_write = true;
            }
        }
        self.admission_bytes = 0;
        if std::mem::take(&mut self.admission_overflow) {
            self.recovery_requested = true;
            self.publish_status();
        }
        // A Refresh pause belongs to its contest view.
        if !self.paused.is_empty() {
            self.paused.clear();
            self.topology_dirty = true;
        }
        let scopes = self
            .contests
            .values()
            .map(|contest| contest.context.generation.scope().clone())
            .collect();
        self.worker.invalidate_scopes_and_join(scopes)?;
        // The next session gets new scopes, so no result, run ID or command of the ended
        // one can reach it. Epochs are kept: callbacks in the inbox are still absorbed.
        let mut renewed = HashMap::new();
        for contest in self.contests.values_mut() {
            let context = Arc::new(contest.context.renewed());
            let (generation, results) = self.worker.register_shared(context.clone())?;
            renewed.insert(contest.epoch, generation.scope().clone());
            contest.context = context;
            contest.results = results;
            contest.invalidate_samples();
        }
        self.discard_cancelled_checks();
        for source in self.sources.values_mut() {
            if let Some(stamp) = source.overflow_stamp.take() {
                source.stamp = stamp;
                source.unconsumed_since = None;
                source.baseline_pending = false;
                source.require_new_write = true;
            }
            if let Some(scope) = renewed.get(&source.epoch) {
                source.target = scope.target(&source.target.task_id);
            }
        }
        self.publish_status();
        Ok(())
    }

    /// Indexes the contest and takes its remaining baselines before the view attaches, ahead
    /// of the background initialization of the other contests.
    fn prepare_and_open(
        &mut self,
        destination: &Path,
        contest: &Contest,
    ) -> io::Result<RunRegistration> {
        let id = contest.contest_id.as_str();
        let indexed = self.pending.contains_key(id);
        if indexed {
            self.index_pending(id);
        }
        if let Some(epoch) = self.contests.get(id).map(|contest| contest.epoch) {
            self.take_baselines_of(epoch);
            #[cfg(target_os = "macos")]
            {
                if self.is_stopping() {
                    return Err(closed());
                }
                if self.sync_macos_registrations(Some(id))? {
                    self.publish_status();
                }
            }
            if indexed && let Some(contest) = self.contests.get(id) {
                let _ = contest
                    .results
                    .send(Message::WorkspaceWatchWarning(self.warning_summary()));
            }
        }
        self.finish_initialization_if_done()?;
        self.publish_progress();
        #[cfg(target_os = "macos")]
        self.ensure_macos_ready(id)?;
        self.open(destination, contest)
    }

    fn open(&mut self, destination: &Path, contest: &Contest) -> io::Result<RunRegistration> {
        self.synchronize_sample_checks();
        let watched = self.contests.get_mut(&contest.contest_id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "contest has no healthy Workspace watch route: {}",
                    destination.display()
                ),
            )
        })?;
        watched.context.revalidate()?;
        if !watched.context.matches_view(destination, contest)? {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "contest changed before attaching its Workspace view",
            ));
        }
        let registration = (watched.context.generation.clone(), watched.results.clone());
        let checked = (|| {
            if let SampleCheck::Verified(tests) = &watched.samples
                && watched
                    .context
                    .watch_tests_identity()
                    .is_ok_and(|live| live == *tests)
                && self
                    .file_watcher
                    .with_sample_version(self.sample_version, || ())
                    .is_some()
            {
                return Ok(());
            }
            watched.invalidate_samples();
            let checked = watched
                .context
                .verify_watch_samples(&|| self.stop.load(Ordering::Acquire))?;
            watched.context.revalidate()?;
            if watched.context.watch_tests_identity()? != checked.tests {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "contest samples changed while attaching its Workspace view",
                ));
            }
            self.file_watcher
                .with_sample_version(self.sample_version, || {
                    if let Some(reason) = checked.repair {
                        Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "contest data requires repair: {}: {}",
                                destination.display(),
                                reason.description()
                            ),
                        ))
                    } else {
                        watched.samples = SampleCheck::Verified(checked.tests);
                        Ok(())
                    }
                })
                .unwrap_or_else(|| {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "contest samples changed while attaching its Workspace view",
                    ))
                })
        })();
        // A synchronous check supersedes a waiting save's token, including on failure.
        self.discard_cancelled_checks();
        self.restart_sample_checks();
        checked.map(|()| registration)
    }

    fn process(&mut self, batch: WorkspaceBatch) -> io::Result<()> {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .peak_paths = batch.peak_paths;
        // Refresh topology before applying saved paths. Their captured epoch must still match.
        let reconcile = batch.reconcile || batch.rescan || self.retry;
        #[cfg(test)]
        if batch.synthetic && (batch.reconcile || batch.rescan) {
            self.file_watcher.invalidate_samples_for_test();
        }
        self.synchronize_sample_checks();
        if reconcile {
            self.reconcile(batch.error.as_deref())?;
        }
        if batch.reconcile || batch.rescan {
            // Saves that waited for an invalidated check, of generations still live.
            self.restart_sample_checks();
        }
        let mut verified = HashMap::new();
        let previous_budget = self.immediate_remaining;
        for changed in batch.paths {
            let event = SourceEvent::Notification(changed.detected_at);
            self.source_event(&changed.path, changed.epoch, event, &mut verified)?;
        }
        if self.immediate_remaining != previous_budget
            && (self.immediate_remaining != 0 || self.admissions.is_empty())
        {
            self.publish_pending_notification();
        }
        // A new registration may have opened a fresh fixed window. Its recovery
        // marker will be delivered with that window's ordinary notifications.
        self.recovery_requested |=
            batch.recover || (reconcile && !self.file_watcher.recovery_pending());
        self.topology_dirty |= verified.values().any(|valid| !valid);
        Ok(())
    }

    fn publish_pending_notification(&self) {
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(save) = status.pending_notification.take() {
            status.latest_notification = Some(save);
        }
    }

    fn has_recovery_work(&self) -> bool {
        self.recovery.is_some() || self.recovery_requested
    }

    fn advance_recovery(&mut self, event: SourceEvent) -> io::Result<()> {
        let mut pass = match self.recovery.take() {
            Some(pass) => pass,
            None if self.has_recovery_work() => {
                self.recovery_requested = false;
                let Some((last, _)) = self.sources.last_key_value() else {
                    return Ok(());
                };
                SourcePass {
                    after: None,
                    through: last.clone(),
                    through_epoch: self.next_epoch,
                }
            }
            None => return Ok(()),
        };
        let deadline = Instant::now() + SOURCE_SLICE_TIME;
        let lower = pass.after.as_deref().map_or(Unbounded, Excluded);
        let batch: Vec<_> = self
            .sources
            .range::<Path, _>((lower, Included(pass.through.as_path())))
            .take(SOURCE_SLICE_CANDIDATES)
            .map(|(path, source)| (path.clone(), source.epoch))
            .collect();
        let hit_candidate_limit = batch.len() == SOURCE_SLICE_CANDIDATES;
        let mut candidates = batch.into_iter();
        // Recheck ownership within each slice. A successful check from an earlier
        // turn cannot authorize work after a Refresh or external move.
        let mut verified = HashMap::new();
        for (path, epoch) in candidates.by_ref() {
            if self.is_stopping() {
                return Ok(());
            }
            // New registrations have their own baseline and a later recovery
            // request. A replaced path must never be read on behalf of this pass.
            if epoch <= pass.through_epoch {
                self.source_event(&path, epoch, event, &mut verified)?;
            }
            pass.after = Some(path);
            if Instant::now() >= deadline {
                break;
            }
        }
        if (hit_candidate_limit || candidates.len() > 0)
            && pass.after.as_deref() != Some(pass.through.as_path())
        {
            self.recovery = Some(pass);
        }
        self.topology_dirty |= verified.values().any(|valid| !valid);
        Ok(())
    }

    fn source_event(
        &mut self,
        path: &Path,
        epoch: u64,
        event: SourceEvent,
        verified: &mut HashMap<u64, bool>,
    ) -> io::Result<()> {
        if self.is_stopping() {
            return Ok(());
        }
        let notified = matches!(event, SourceEvent::Notification(_));
        let Some(source) = self
            .sources
            .get_mut(path)
            .filter(|source| source.epoch == epoch)
        else {
            return Ok(());
        };
        // A pass compares with the baseline. Before the baseline only a notification shows a
        // write after registration; the baseline read later is the start state.
        if !notified && source.baseline_pending {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if let Some(directory) = path.parent()
            && !self
                .installed
                .get(directory)
                .is_some_and(|registration| registration.epoch == Some(epoch))
            && (notified || !self.macos_registrations.failed_epoch(directory, epoch))
        {
            // Unregistered sources enter recovery only after a confirmed registration
            // attempt has failed. Baselines staged for their first attempt stay untouched.
            return Ok(());
        }
        let Some(contest) = self
            .contests
            .get(source.target.scope.contest_id())
            .filter(|contest| contest.epoch == epoch)
        else {
            return Ok(());
        };
        let pending_notification = || {
            matches!(event, SourceEvent::Recovery)
                && self.file_watcher.has_pending_source(path, epoch)
        };
        if pending_notification() {
            return Ok(());
        }
        let detected_at = match event {
            SourceEvent::Notification(at) => {
                // Kept until this write is consumed below.
                source.unconsumed_since = Some(at);
                at
            }
            SourceEvent::Recovery => source.unconsumed_since.unwrap_or_else(Instant::now),
        };
        let stamp = match contest.context.source_stamp(&source.path) {
            Ok(stamp) => stamp,
            Err(error)
                if error.kind() == io::ErrorKind::InvalidInput
                    && error.raw_os_error().is_none() =>
            {
                // An entry that failed the no-follow regular-file check is no longer runnable.
                None
            }
            Err(_) => {
                // A write/rename can still be in progress. Leave the old fingerprint so
                // another notification or reconciliation can recover the final state.
                self.retry = true;
                return Ok(());
            }
        };
        let different = match (&stamp, &source.stamp) {
            (Some(found), Some(known)) => !found.same_write_as(known),
            (None, None) => false,
            _ => true,
        };
        if notified || different {
            (self.debugged).changed(source.target.scope.contest_id(), &source.name);
        }
        // FSEvents can repeat creation/data flags on a chmod. A ctime-only change with
        // the same fingerprint and mtime is not evidence of a save. Keep the baseline
        // so repeated notifications for that metadata state are ignored too.
        #[cfg(target_os = "macos")]
        if let (Some(current), Some(previous)) = (&stamp, &source.stamp)
            && current.metadata_only_change_from(previous)
        {
            source.unconsumed_since = None;
            return Ok(());
        }
        if self.suspended {
            // A later callback for this write, delivered after the next open, is then
            // deduplicated like a late notification of a recovered write.
            source.stamp = stamp;
            source.overflow_stamp = None;
            source.unconsumed_since = None;
            source.baseline_pending = false;
            // A newer callback can be in the live inbox while an older Home-side
            // callback is being absorbed. Do not deduplicate that later notification.
            source.require_new_write = !self.file_watcher.has_pending_source(path, epoch);
            return Ok(());
        }
        let Some(stamp) = stamp else {
            if self.stop.load(Ordering::Acquire) || self.worker.is_stopping() {
                return Ok(());
            }
            source.stamp = None;
            source.overflow_stamp = None;
            source.unconsumed_since = None;
            source.baseline_pending = false;
            source.require_new_write = !notified;
            // The bound directory was checked by source_stamp. The baseline can be empty
            // even if the view has already issued work. Fence the observed absence before
            // save admission or a newer notification, which will inspect the path again.
            self.admissions.retain(|admission| {
                let keep = admission.epoch != epoch || admission.path != path;
                if !keep {
                    self.admission_bytes -= admission.estimated_bytes();
                }
                keep
            });
            return self.remove_source(path, epoch);
        };
        if let Some(previous) = &source.stamp
            && (!notified || source.require_new_write)
            && stamp.same_write_as(previous)
        {
            source.unconsumed_since = None;
            return Ok(());
        }
        let previous_fingerprint = source.stamp.as_ref().map(|stamp| &stamp.fingerprint);
        let unchanged = !notified && previous_fingerprint == Some(&stamp.fingerprint);
        if !unchanged
            && !*verified
                .entry(epoch)
                .or_insert_with(|| contest.context.revalidate().is_ok())
        {
            return Ok(());
        }
        // A save is admitted here only when its contest's sample check has passed and no
        // earlier save is waiting. Otherwise it reserves its place: the check runs on the
        // verifier thread and this thread goes on with commands and notifications.
        let id = source.target.scope.contest_id().to_owned();
        let ready = !unchanged && contest.samples_verified() && self.admissions.is_empty();
        if ready && self.sample_warnings.remove(&id).is_some() {
            self.publish_status();
        }
        let Some(source) = self
            .sources
            .get_mut(path)
            .filter(|source| source.epoch == epoch)
        else {
            return Ok(());
        };
        // A callback may have arrived while the file or ownership was being checked.
        // Once this check passes, later delivery of the same write is deduplicated.
        if self.stop.load(Ordering::Acquire) || self.worker.is_stopping() || pending_notification()
        {
            return Ok(());
        }
        if unchanged {
            source.require_new_write = false;
            source.stamp = Some(stamp);
            source.overflow_stamp = None;
            source.unconsumed_since = None;
            return Ok(());
        }

        let admitted = ready
            && self.immediate_remaining > 0
            && self.try_admit(path, epoch, notified, detected_at, None, false)?;
        let waiting = if admitted {
            self.immediate_remaining -= 1;
            None
        } else {
            let admission = Admission {
                serial: self.next_admission + 1,
                path: path.to_path_buf(),
                epoch,
                notified,
                detected_at,
                sequence: None,
            };
            #[cfg(test)]
            let limit = self.admission_limit;
            #[cfg(not(test))]
            let limit = MAX_WAITING_SAVES;
            if self.admissions.len() >= limit
                || self.admission_bytes + admission.estimated_bytes() > MAX_WAITING_SAVE_BYTES
            {
                // Preserve the old baseline for a final-state recovery. This callback
                // never receives a reservation, source selection, or view candidate.
                self.sources
                    .get_mut(path)
                    .expect("live source")
                    .overflow_stamp = Some(Some(stamp));
                if !std::mem::replace(&mut self.admission_overflow, true) {
                    self.publish_status();
                }
                return Ok(());
            }
            Some(admission)
        };
        let source = self.sources.get_mut(path).expect("live source");
        source.stamp = Some(stamp);
        source.overflow_stamp = None;
        source.unconsumed_since = None;
        source.baseline_pending = false;
        source.require_new_write = !notified;
        let Some(mut admission) = waiting else {
            return Ok(());
        };
        admission.sequence = Some({
            let mut status = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            status.reserved += 1;
            status.reserved
        });
        self.next_admission = admission.serial;
        self.admission_bytes += admission.estimated_bytes();
        self.admissions.push_back(admission);
        self.request_sample_check(&id);
        Ok(())
    }

    /// Check the live binding outside the callback lock. The final version gate covers
    /// every public effect of admission, including source selection and preemption.
    fn try_admit(
        &mut self,
        path: &Path,
        epoch: u64,
        notified: bool,
        detected_at: Instant,
        sequence: Option<u64>,
        revalidate: bool,
    ) -> io::Result<bool> {
        let Some(contest) = self
            .sources
            .get(path)
            .filter(|source| source.epoch == epoch)
            .and_then(|source| self.contests.get_mut(source.target.scope.contest_id()))
            .filter(|contest| contest.epoch == epoch)
        else {
            return Ok(true);
        };
        if revalidate && contest.context.revalidate().is_err() {
            self.topology_dirty = true;
            return Ok(true);
        }
        let SampleCheck::Verified(tests) = &contest.samples else {
            return Ok(false);
        };
        if !contest
            .context
            .watch_tests_identity()
            .is_ok_and(|live| live == *tests)
        {
            contest.invalidate_samples();
            return Ok(false);
        }
        #[cfg(test)]
        if let Some(hook) = self.before_admit.take() {
            hook(&self.file_watcher);
        }
        self.file_watcher
            .with_current_samples(self.sample_version, || {
                let Some(permit) = self.worker.reserve_workspace_save() else {
                    return Ok(false);
                };
                self.admit(path, epoch, notified, detected_at, sequence, permit)?;
                Ok(true)
            })
            .unwrap_or(Ok(false))
    }

    /// Sends the run request of a save with the sequence it reserved or a new one. The send and the sequence share the status lock, the boundary
    /// at which a manual switch fences saves.
    fn admit(
        &self,
        path: &Path,
        epoch: u64,
        notified: bool,
        detected_at: Instant,
        sequence: Option<u64>,
        permit: WorkspaceSavePermit,
    ) -> io::Result<()> {
        let Some(source) = self
            .sources
            .get(path)
            .filter(|source| source.epoch == epoch)
        else {
            return Ok(());
        };
        let Some(contest) = self
            .contests
            .get(source.target.scope.contest_id())
            .filter(|contest| contest.epoch == epoch)
        else {
            return Ok(());
        };
        let generation = &contest.context.generation;
        let gate = generation.source_gate(&source.target.task_id);
        let sender = self.worker.sender();
        let revision = gate.select_source(&source.name);
        let request = generation.samples_request(
            &source.target.task_id,
            source.name.clone(),
            source.name.language() == Language::Cpp && contest.results.debug_enabled(),
            detected_at,
        );
        contest.results.send(Message::WorkspaceSource {
            target: source.target.clone(),
            revision,
            path: source.path.clone(),
            name: source.name.clone(),
        })?;
        let mut status = self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sender
            .send(RunWorkerCommand::WorkspaceSave {
                permit,
                command: Box::new(RunWorkerCommand::Run(request)),
            })
            .map_err(|_| closed())?;
        status.accepted += 1;
        let sequence = sequence.unwrap_or_else(|| {
            status.reserved += 1;
            status.reserved
        });
        let origin = if notified {
            SaveOrigin::Notification
        } else {
            SaveOrigin::Reconciliation
        };
        let save = SaveReceipt {
            sequence,
            target: source.target.clone(),
            name: source.name.clone(),
            path: source.path.clone(),
            origin,
            context: contest.context.clone(),
            results: contest.results.clone(),
        };
        if origin == SaveOrigin::Notification
            && path
                .parent()
                .is_some_and(|parent| self.installed.contains_key(parent))
        {
            status.pending_notification = Some(save.clone());
        }
        status.latest_save = Some(save);
        Ok(())
    }

    fn remove_source(&self, path: &Path, epoch: u64) -> io::Result<()> {
        let Some(source) = self
            .sources
            .get(path)
            .filter(|source| source.epoch == epoch)
        else {
            return Ok(());
        };
        let Some(contest) = self
            .contests
            .get(source.target.scope.contest_id())
            .filter(|contest| contest.epoch == epoch)
        else {
            return Ok(());
        };
        let gate = contest
            .context
            .generation
            .source_gate(&source.target.task_id);
        let retired_before = gate.remove_source(&source.name);
        let removed = contest.results.source_removed(
            &contest.context.generation,
            &source.target,
            &source.name,
        );
        if let Some(revision) = retired_before {
            contest.results.send(Message::WorkspaceSourceRemoved {
                target: source.target.clone(),
                revision,
                name: source.name.clone(),
            })?;
        }
        if !removed && retired_before.is_none() {
            return Ok(());
        }
        self.worker
            .sender()
            .send(RunWorkerCommand::SourceRemoved {
                target: source.target.clone(),
                source: source.name.clone(),
                retired_before,
            })
            .map_err(|_| closed())?;
        Ok(())
    }

    /// Starts the sample check of `id` if a waiting save needs it and none is in progress.
    fn request_sample_check(&mut self, id: &str) {
        self.synchronize_sample_checks();
        let Some(contest) = self.contests.get(id) else {
            return;
        };
        if self.suspended
            || !matches!(contest.samples, SampleCheck::Unverified)
            || !self
                .admissions
                .iter()
                .any(|admission| admission.epoch == contest.epoch)
            || self
                .file_watcher
                .with_current_samples(self.sample_version, || ())
                .is_none()
        {
            return;
        }
        self.next_token += 1;
        let token = self.next_token;
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Job {
            token,
            context: contest.context.clone(),
            cancel: cancel.clone(),
        };
        let submitted = match &self.verifier {
            Some(verifier) => verifier.submit(job),
            None => Submit::Ended(job),
        };
        let outcome = match submitted {
            Submit::Queued => Ok(()),
            Submit::Full => return,
            Submit::Ended(job) => {
                self.resolve_ended_verifier();
                self.start_sample_verifier(job)
            }
        };
        // Only publish the new token after the old verifier's results and failures have
        // been accounted for. A failed start uses the same failure path as a lost verdict.
        self.contests.get_mut(id).expect("checking contest").samples = SampleCheck::Verifying {
            token,
            cancel,
            through: self.next_admission,
        };
        if let Err(error) = outcome {
            self.apply_verdict(Verdict {
                token,
                outcome: Err(error),
            });
        }
    }

    fn start_sample_verifier(&mut self, job: Job) -> io::Result<()> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_verifier_spawn) {
            return Err(io::Error::other("sample verifier spawn failed"));
        }
        let wake = self.wake.clone();
        let waking = self.waking.clone();
        let verifier = SampleVerifier::spawn(
            self.file_watcher.lifetime(),
            move || {
                if let Some(wake) = &wake
                    && !waking.swap(true, Ordering::AcqRel)
                    && wake.try_send(Command::Wake).is_err()
                {
                    waking.store(false, Ordering::Release);
                }
            },
            #[cfg(test)]
            self.verification_hook.clone(),
        )?;
        if !matches!(verifier.submit(job), Submit::Queued) {
            return Err(io::Error::other(
                "contest-level sample check thread ended before its first job",
            ));
        }
        self.verifier = Some(verifier);
        Ok(())
    }

    /// Drain verdicts already sent by the old worker, then fail every unresolved token.
    /// Retrying the same failed reservations would allow permanent failures to loop.
    fn resolve_ended_verifier(&mut self) {
        let Some(verifier) = self.verifier.take() else {
            return;
        };
        while let Taken::Verdict(verdict) = verifier.take() {
            self.apply_verdict(verdict);
        }
        let lost: Vec<_> = self
            .contests
            .values()
            .filter_map(|contest| match contest.samples {
                SampleCheck::Verifying { token, .. } => Some(token),
                _ => None,
            })
            .collect();
        for token in lost {
            self.apply_verdict(Verdict {
                token,
                outcome: Err(io::Error::other("contest-level sample check thread ended")),
            });
        }
        self.synchronize_sample_checks();
    }

    /// Refill from the oldest reservation after invalidation. Other jobs are submitted
    /// as saves arrive or when they reach the head.
    fn restart_sample_checks(&mut self) {
        if let Some(id) = self
            .admissions
            .front()
            .and_then(|admission| self.sources.get(&admission.path))
            .map(|source| source.target.scope.contest_id().to_owned())
        {
            self.request_sample_check(&id);
        }
    }

    fn pop_admission(&mut self) {
        if let Some(admission) = self.admissions.pop_front() {
            self.admission_bytes -= admission.estimated_bytes();
        }
    }

    /// Leaves the next UI command a turn even when a burst becomes ready at once.
    /// Returns true when the slice ended with possible immediate work still queued.
    fn advance_admissions(&mut self) -> io::Result<bool> {
        self.synchronize_sample_checks();
        let deadline = Instant::now() + ADMISSION_SLICE_TIME;
        let mut processed = 0;
        while processed < ADMISSION_SLICE_ITEMS {
            match self
                .verifier
                .as_ref()
                .map_or(Taken::Empty, SampleVerifier::take)
            {
                Taken::Verdict(verdict) => {
                    self.apply_verdict(verdict);
                    processed += 1;
                }
                Taken::Empty => break,
                Taken::Ended => {
                    self.resolve_ended_verifier();
                    processed += 1;
                    break;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        let mut blocked = false;
        while processed < ADMISSION_SLICE_ITEMS && (processed == 0 || Instant::now() < deadline) {
            let Some(admission) = self.admissions.front() else {
                break;
            };
            if self.is_stopping()
                || self.suspended
                || self
                    .file_watcher
                    .with_current_samples(self.sample_version, || ())
                    .is_none()
            {
                blocked = true;
                break;
            }
            processed += 1;
            let contest = self
                .sources
                .get(&admission.path)
                .filter(|source| source.epoch == admission.epoch)
                .and_then(|source| self.contests.get(source.target.scope.contest_id()))
                .filter(|contest| contest.epoch == admission.epoch && !contest.context.is_stale());
            let Some(contest) = contest else {
                self.pop_admission();
                continue;
            };
            if !contest.samples_verified() {
                let id = contest.context.generation.scope().contest_id().to_owned();
                let serial = admission.serial;
                self.request_sample_check(&id);
                if self
                    .admissions
                    .front()
                    .is_some_and(|front| front.serial == serial)
                {
                    blocked = true;
                    break;
                }
                continue;
            }
            let path = admission.path.clone();
            let epoch = admission.epoch;
            let notified = admission.notified;
            let detected_at = admission.detected_at;
            let sequence = admission.sequence;
            if !self.try_admit(&path, epoch, notified, detected_at, sequence, true)? {
                self.synchronize_sample_checks();
                self.restart_sample_checks();
                blocked = true;
                break;
            }
            self.pop_admission();
        }
        if self.admissions.is_empty() && std::mem::take(&mut self.admission_overflow) {
            self.recovery_requested = true;
            self.publish_status();
        }
        let more = !blocked
            && (processed == ADMISSION_SLICE_ITEMS
                || (processed > 0 && Instant::now() >= deadline));
        // Keep the preceding candidate fenced while immediately available work is only
        // waiting for the next slice. Publish when drained or waiting on a dependency.
        if !more || self.admissions.is_empty() {
            self.publish_pending_notification();
        }
        Ok(more)
    }

    /// Only the active token of the current inbox version can change the sample state.
    fn apply_verdict(&mut self, verdict: Verdict) {
        #[cfg(test)]
        if let Some(hook) = self.verdict_hook.as_mut() {
            hook();
        }
        self.synchronize_sample_checks();
        let Some((id, contest)) = self.contests.iter_mut().find(|(_, contest)| {
            matches!(contest.samples, SampleCheck::Verifying { token, .. } if token == verdict.token)
        }) else {
            return;
        };
        let SampleCheck::Verifying { through, .. } = contest.samples else {
            unreachable!()
        };
        let epoch = contest.epoch;
        let destination = contest.context.destination().to_path_buf();
        let retry = verdict.outcome.is_err();
        let warning = match verdict.outcome {
            Ok(WatchSamples { tests, repair }) => {
                if !contest
                    .context
                    .watch_tests_identity()
                    .is_ok_and(|live| live == tests)
                {
                    self.file_watcher
                        .with_sample_version(self.sample_version, || {
                            contest.samples = SampleCheck::Unverified;
                        });
                    return;
                }
                let Some(reason) = repair else {
                    let applied =
                        self.file_watcher
                            .with_sample_version(self.sample_version, || {
                                contest.samples = SampleCheck::Verified(tests);
                            });
                    if applied.is_some() && self.sample_warnings.remove(id).is_some() {
                        self.publish_status();
                    }
                    return;
                };
                format!(
                    "{}: contest data requires repair ({}); saves are not run",
                    destination.display(),
                    reason.description()
                )
            }
            Err(error) => format!(
                "{}: cannot verify samples ({error}); saves are not run",
                destination.display()
            ),
        };
        let applied = self
            .file_watcher
            .with_sample_version(self.sample_version, || {
                contest.samples = SampleCheck::Unverified;
            });
        if applied.is_some() {
            // Scanning the pending saves and publishing warnings can be expensive.
            // The state transition above fixes their order relative to the callback.
            self.admissions.retain(|admission| {
                let keep = admission.epoch != epoch || admission.serial > through;
                if !keep {
                    self.admission_bytes -= admission.estimated_bytes();
                }
                keep
            });
            self.sample_warnings.insert(id.clone(), warning);
            self.retry |= retry;
            self.publish_status();
        }
    }

    /// Ends the verifier thread, cancelling a check in progress at its next problem boundary.
    fn stop_verifier(&mut self) -> io::Result<()> {
        self.admissions.clear();
        self.admission_bytes = 0;
        #[cfg(test)]
        let limit = self.verifier_stop_limit;
        #[cfg(not(test))]
        let limit = VERIFIER_STOP_LIMIT;
        self.verifier
            .take()
            .map_or(Ok(()), |verifier| verifier.stop(limit))
    }

    /// Applies every verdict and admits every save that waits for one, on this thread.
    #[cfg(test)]
    fn settle_admissions(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(8);
        self.advance_admissions().unwrap();
        while !self.admissions.is_empty() {
            assert!(
                Instant::now() < deadline,
                "saves still wait for their sample checks"
            );
            if self
                .file_watcher
                .with_current_samples(self.sample_version, || ())
                .is_none()
                && let Some(batch) = self.file_watcher.take_ready()
            {
                self.process(batch).unwrap();
                self.advance_admissions().unwrap();
                continue;
            }
            let taken = self.verifier.as_ref().map_or(Taken::Empty, |verifier| {
                verifier.take_within(Duration::from_millis(50))
            });
            if let Taken::Verdict(verdict) = taken {
                self.apply_verdict(verdict);
            } else if self.verifier.is_none() {
                thread::sleep(POLL);
            }
            self.advance_admissions().unwrap();
        }
    }

    fn retire(&mut self, id: &str) -> io::Result<()> {
        self.retire_many(std::iter::once(id.to_owned()))
    }

    fn retire_many(&mut self, ids: impl IntoIterator<Item = String>) -> io::Result<()> {
        let mut epochs = HashSet::new();
        let mut scopes = HashSet::new();
        for id in ids {
            self.sample_warnings.remove(&id);
            if let Some(mut contest) = self.contests.remove(&id) {
                contest.invalidate_samples();
                let _ = contest.results.send(Message::WorkspaceWatchInvalidated);
                epochs.insert(contest.epoch);
                scopes.insert(contest.context.generation.scope().clone());
            }
        }
        if scopes.is_empty() {
            return Ok(());
        }
        self.discard_cancelled_checks();
        self.sources
            .retain(|_, source| !epochs.contains(&source.epoch));
        self.unstamped
            .retain(|path| self.sources.contains_key(path));
        // Saves of a retired generation are never admitted.
        self.admissions.retain(|admission| {
            let keep = !epochs.contains(&admission.epoch);
            if !keep {
                self.admission_bytes -= admission.estimated_bytes();
            }
            keep
        });
        if self.worker.is_stopping() {
            return Ok(());
        }
        match self.worker.invalidate_scopes_and_join(scopes) {
            Err(_) if self.worker.is_stopping() => Ok(()),
            result => result,
        }
    }

    fn retire_all(&mut self) -> io::Result<()> {
        let ids: Vec<_> = self.contests.keys().cloned().collect();
        self.retire_many(ids)
    }

    /// Ends the index and closes every directory handle before the thread ends, so that a
    /// stopped watcher no longer blocks a rename. A handle can stay open after an error, and
    /// also after a success if `CancelIo` failed (see `WorkspaceFileWatcher::close`).
    /// FSEvents holds no directory handles.
    fn release_registrations(self) -> io::Result<()> {
        #[cfg(not(target_os = "macos"))]
        {
            let directories = self.installed.into_keys().collect();
            #[cfg(test)]
            let limit = self.release_limit;
            #[cfg(not(test))]
            let limit = RELEASE_LIMIT;
            self.file_watcher.close(directories, limit)
        }
        #[cfg(target_os = "macos")]
        Ok(())
    }

    fn reconcile(&mut self, backend_error: Option<&str>) -> io::Result<()> {
        if self.is_stopping() {
            return Ok(());
        }
        if workspace::contest_directory_identity(&self.root)? != self.root_identity {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Workspace directory was replaced",
            ));
        }
        self.retry = false;
        self.topology_dirty = false;
        let mut diagnostics = Diagnostics::default();
        if let Some(error) = backend_error {
            diagnostics.report(error.to_owned());
        }
        let mut desired = BTreeMap::new();
        let mut interests = WatchInterests::default();
        let mut routes = BTreeMap::new();
        let observed_root = watcher::watch_directory(&self.root)?;
        desired.insert(
            observed_root.clone(),
            WorkspaceRegistration::for_parent(self.root_identity.clone()),
        );
        interests.parents.insert(observed_root.clone());
        interests
            .paths
            .insert(observed_root.join(".atc-workspace.toml"), None);
        match BatchWorkspace::scan_watch(&self.root, UpdateCancellation::for_batch(&self.stop)) {
            Ok((workspace, discovery)) if discovery.complete => {
                for (path, error) in discovery.errors {
                    diagnostics.report(format!("{}: {error}", path.display()));
                }
                let mut known_parents = HashMap::new();
                for parent in workspace.watch_parents()? {
                    let path = parent.path;
                    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
                        && let Some(observed) = known_parents
                            .get(parent)
                            .map(|path: &PathBuf| path.join(name))
                    {
                        // A configured component can have spaces and may not exist yet.
                        interests.paths.insert(observed, None);
                    }
                    match parent.identity.and_then(|identity| {
                        identity
                            .map(|identity| {
                                watcher::watch_directory(&path).map(|observed| (observed, identity))
                            })
                            .transpose()
                    }) {
                        Ok(Some((observed, identity))) => {
                            known_parents.insert(path, observed.clone());
                            interests.parents.insert(observed.clone());
                            desired.insert(observed, WorkspaceRegistration::for_parent(identity));
                        }
                        Ok(None) => {}
                        Err(error) => diagnostics.report(format!("{}: {error}", path.display())),
                    }
                }
                for (id, path, found) in discovery.contests {
                    match found.and_then(|found| workspace.watch_route(&id, &found)) {
                        Ok(Some(route)) if !self.paused.contains(&id) => {
                            routes.insert(id, route);
                        }
                        Ok(_) => {}
                        Err(error) => diagnostics.report(format!("{}: {error}", path.display())),
                    }
                }
            }
            Ok(_) => return Ok(()),
            Err(error) => diagnostics.report(format!("Workspace discovery: {error}")),
        }

        let mut manifests = HashMap::new();
        let mut expired = Vec::new();
        for (id, current) in &self.contests {
            if let Some(route) = routes.get(id)
                && let Some(stamp) = current.context.reconcile_watch_route(route)
            {
                manifests.insert(route.destination.clone(), Some(stamp));
            } else {
                expired.push(id.clone());
            }
        }
        self.retire_many(expired)?;

        let mut pending = BTreeMap::new();
        for (id, route) in routes {
            if self.is_stopping() {
                return Ok(());
            }
            let path = route.destination.clone();
            let observed = match watcher::watch_directory(&path) {
                Ok(path) => path,
                Err(error) => {
                    #[cfg(target_os = "macos")]
                    self.retire(&id)?;
                    manifests.remove(&path);
                    diagnostics.report(format!("{}: {error}", path.display()));
                    continue;
                }
            };
            // Windows blocks rename of a directory with an open handle to a descendant,
            // even with FILE_SHARE_DELETE. Poll metadata without watching .atc itself.
            manifests
                .entry(path.clone())
                .or_insert_with(|| workspace::watch_manifest_stamp(&path));
            #[cfg(target_os = "macos")]
            if self
                .contests
                .get(&id)
                .is_some_and(|contest| contest.directory != observed)
            {
                self.retire(&id)?;
            }
            let indexed = self.contests.contains_key(&id);
            #[cfg(not(target_os = "macos"))]
            {
                desired.insert(
                    observed.clone(),
                    WorkspaceRegistration::new(route.destination_identity().clone()),
                );
                if !indexed {
                    // Registered now and indexed later. Callbacks there are held meanwhile.
                    interests
                        .pending
                        .insert(observed.clone(), route.destination_identity().clone());
                }
            }
            if indexed || cfg!(not(target_os = "macos")) {
                interests.paths.insert(observed.join(".atc"), None);
                interests.paths.insert(observed.join("tests"), None);
                interests.contests.insert(observed.clone());
            }
            if !indexed {
                pending.insert(
                    id,
                    PendingContest {
                        route,
                        directory: observed,
                    },
                );
            }
        }
        self.pending = pending;
        for (path, source) in &self.sources {
            interests.paths.insert(path.clone(), Some(source.epoch));
        }
        self.manifests = manifests;
        self.file_watcher.set_interests(interests);

        #[cfg(target_os = "macos")]
        {
            self.macos_registrations.anchors = desired;
            self.sync_macos_registrations(None)?;
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Interests are installed and each registration has issued its first read
            // before any new baseline is taken (`advance_initialization`), so no write after
            // registration is missed.
            let changed = self.update_registrations(desired, &mut diagnostics);
            #[cfg(test)]
            self.reach(StartupPoint::Registered);
            self.recovery_requested |= changed;
        }

        self.diagnostics = diagnostics;
        self.publish_status();
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    fn update_registrations(
        &mut self,
        desired: BTreeMap<PathBuf, WorkspaceRegistration>,
        diagnostics: &mut Diagnostics,
    ) -> bool {
        let mut changed = false;
        let removed: Vec<_> = self
            .installed
            .iter()
            .filter(|(path, identity)| desired.get(*path) != Some(*identity))
            .map(|(path, _)| path.clone())
            .collect();
        for path in removed {
            match self.file_watcher.unregister(&path) {
                Ok(()) => {
                    self.installed.remove(&path);
                    changed = true;
                }
                Err(error) => diagnostics.report(format!("unwatch {}: {error}", path.display())),
            }
        }
        // Removing a registration does not wait for its handle to close: no later step of
        // a running watcher renames an ancestor of it, and the notify server's wait for the
        // cancelled read has no limit. Only stopping the watcher confirms the release.
        for (path, identity) in desired {
            if self.installed.contains_key(&path) {
                continue;
            }
            #[cfg(test)]
            let registered = if self.refused_registrations.contains(&path) {
                Err(io::Error::other("registration refused for test"))
            } else {
                self.file_watcher.register(&path)
            };
            #[cfg(not(test))]
            let registered = self.file_watcher.register(&path);
            match registered {
                Ok(()) => {
                    self.installed.insert(path, identity);
                    changed = true;
                }
                Err(error) => diagnostics.report(format!("watch {}: {error}", path.display())),
            }
        }
        changed
    }

    fn add_contest(
        &mut self,
        id: &str,
        route: ExplicitContestRoute,
        observed: &Path,
    ) -> io::Result<()> {
        let destination = route.destination.clone();
        let Some((contest, metadata)) = diagnose_watch_contest(&route, id)? else {
            return Ok(());
        };
        let sources = build_watched_sources(&destination, &contest)?;
        #[cfg(target_os = "macos")]
        let mut registration = WorkspaceRegistration::new(route.destination_identity().clone());
        let context = Arc::new(RunContext::from_watch_route(
            &self.root,
            route,
            &contest,
            metadata,
            self.config.clone(),
        )?);
        let (generation, results) = self.worker.register_shared(context.clone())?;
        self.next_epoch = self
            .next_epoch
            .checked_add(1)
            .expect("Workspace watch epoch exhausted");
        let epoch = self.next_epoch;
        let mut interests = Vec::new();
        for source in sources {
            let Some(name) = source.path.file_name() else {
                continue;
            };
            let observed = observed.join(name);
            self.unstamped.push_back(observed.clone());
            interests.push((observed.clone(), epoch));
            self.sources.insert(
                observed,
                SourceEntry {
                    target: generation
                        .scope()
                        .target(&contest.problems[source.problem].task_id),
                    path: source.path,
                    name: source.name,
                    epoch,
                    stamp: None,
                    // A native event with the baseline's file stamp can be a delayed
                    // coalesced FSEvents notification from before this watch existed.
                    require_new_write: cfg!(target_os = "macos"),
                    overflow_stamp: None,
                    unconsumed_since: None,
                    baseline_pending: true,
                },
            );
        }
        self.file_watcher.index_sources(observed, &interests);
        #[cfg(target_os = "macos")]
        {
            registration.epoch = Some(epoch);
            self.file_watcher.index_fsevents_topology(observed);
        }
        self.contests.insert(
            id.to_owned(),
            WatchedContest {
                context,
                results,
                epoch,
                #[cfg(target_os = "macos")]
                directory: observed.to_owned(),
                #[cfg(target_os = "macos")]
                registration,
                samples: SampleCheck::Unverified,
            },
        );
        Ok(())
    }

    fn has_init_work(&self) -> bool {
        !self.pending.is_empty() || !self.unstamped.is_empty()
    }

    /// Indexes a pending contest: diagnosis, run context, generation and source interests.
    /// Its directory is already registered on Windows and Linux. A failure is reported like
    /// one in a reconciliation, and the next reconciliation finds the route again.
    fn index_pending(&mut self, id: &str) {
        let Some(PendingContest { route, directory }) = self.pending.remove(id) else {
            return;
        };
        let path = route.destination.clone();
        self.indexed_unpublished = true;
        let indexed = self.add_contest(id, route, &directory);
        if !self.contests.contains_key(id) {
            // Not watched, like an unhealthy contest before: discard its held callbacks
            // until the next reconciliation finds the route again.
            self.file_watcher.index_sources(&directory, &[]);
        }
        if let Err(error) = indexed {
            self.diagnostics
                .report(format!("{}: {error}", path.display()));
            self.publish_status();
        }
        #[cfg(not(target_os = "macos"))]
        if !self.initializing && self.contests.contains_key(id) {
            // Like a new registration after the initialization: a pass follows.
            self.recovery_requested = true;
        }
    }

    /// Indexes pending contests that already have held callbacks, so that those callbacks
    /// join the batch they arrived in.
    fn index_notified(&mut self) {
        let index_deadline = Instant::now() + INIT_SLICE_TIME;
        for (position, directory) in self
            .file_watcher
            .notified_pending()
            .into_iter()
            .take(PRIORITY_INDEX_SLICE_ITEMS)
            .enumerate()
        {
            if self.is_stopping() || (position != 0 && Instant::now() >= index_deadline) {
                return;
            }
            let id = self
                .pending
                .iter()
                .find(|(_, pending)| pending.directory == directory)
                .map(|(id, _)| id.clone());
            if let Some(id) = id {
                self.index_pending(&id);
            }
        }
    }

    /// One slice of background initialization: the next baselines, or the next contest.
    /// A contest is indexed as a whole; its baselines are read one source at a time.
    fn advance_initialization(&mut self) -> io::Result<()> {
        if !self.has_init_work() {
            return Ok(());
        }
        let deadline = Instant::now() + INIT_SLICE_TIME;
        for _ in 0..INIT_SLICE_ITEMS {
            if self.is_stopping() {
                break;
            }
            if let Some(path) = self.unstamped.pop_front() {
                self.take_baseline(&path);
            } else if let Some(id) = self.pending.keys().next().cloned() {
                self.index_pending(&id);
            } else {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        self.finish_initialization_if_done()?;
        self.publish_progress();
        Ok(())
    }

    fn finish_initialization_if_done(&mut self) -> io::Result<()> {
        if self.has_init_work() || self.is_stopping() {
            return Ok(());
        }
        if std::mem::take(&mut self.indexed_unpublished) {
            #[cfg(target_os = "macos")]
            self.sync_macos_registrations(None)?;
            // Contests indexed in the background have no warning yet.
            self.publish_status();
        }
        if std::mem::take(&mut self.initializing) {
            #[cfg(test)]
            {
                self.reach(StartupPoint::BaselineTaken);
                self.startup_hook = None;
            }
        }
        Ok(())
    }

    /// Reads the remaining baselines of one contest generation.
    fn take_baselines_of(&mut self, epoch: u64) {
        let (own, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.unstamped)
            .into_iter()
            .partition(|path| {
                self.sources
                    .get(path)
                    .is_some_and(|source| source.epoch == epoch)
            });
        self.unstamped = rest;
        for path in own {
            if self.is_stopping() {
                return;
            }
            self.take_baseline(&path);
        }
    }

    /// Reads one baseline. Windows and Linux call this after the contest directory's
    /// registration; see `initialize`.
    fn take_baseline(&mut self, path: &Path) {
        let Some((source, context)) = self
            .sources
            .get(path)
            .filter(|source| source.baseline_pending)
            .and_then(|source| {
                let contest = self
                    .contests
                    .get(source.target.scope.contest_id())
                    .filter(|contest| contest.epoch == source.epoch)?;
                Some((source.path.clone(), contest.context.clone()))
            })
        else {
            return;
        };
        #[cfg(test)]
        self.reach(StartupPoint::Baseline(path));
        let stamp = context.source_stamp(&source).unwrap_or(None);
        if let Some(entry) = self.sources.get_mut(path)
            && entry.baseline_pending
        {
            entry.stamp = stamp;
            entry.unconsumed_since = None;
            entry.baseline_pending = false;
        }
    }

    fn baselining_epochs(&self) -> HashSet<u64> {
        self.unstamped
            .iter()
            .filter_map(|path| self.sources.get(path).map(|source| source.epoch))
            .collect()
    }

    /// Initialization progress for the status line. On macOS a Contest also needs its
    /// current epoch's logical FSEvents registration.
    fn publish_progress(&self) {
        let progress = self.initializing.then(|| {
            let baselining = self.baselining_epochs();
            let ready = self
                .contests
                .values()
                .filter(|contest| {
                    #[cfg(target_os = "macos")]
                    if self.installed.get(&contest.directory) != Some(&contest.registration) {
                        return false;
                    }
                    !baselining.contains(&contest.epoch)
                })
                .count();
            (ready, self.contests.len() + self.pending.len())
        });
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .initialization = progress;
    }

    /// Runs the background initialization to its end on this thread.
    #[cfg(test)]
    fn complete_initialization(&mut self) {
        while self.has_init_work() && !self.is_stopping() {
            self.advance_initialization().unwrap();
        }
    }

    #[cfg(test)]
    fn reach(&mut self, point: StartupPoint<'_>) {
        if let Some(hook) = self.startup_hook.as_mut() {
            hook(point, &self.file_watcher);
        }
    }

    fn warning_summary(&self) -> Option<String> {
        let mut diagnostics = Diagnostics::default();
        if self.admission_overflow {
            diagnostics.report(
                "Workspace watch is overloaded; excess saves will be checked by reconciliation"
                    .into(),
            );
        }
        if let Some(first) = &self.diagnostics.first {
            diagnostics.report(first.clone());
            diagnostics.count += self.diagnostics.count - 1;
        }
        #[cfg(target_os = "macos")]
        if let Some(warning) = self.macos_registrations.warning() {
            diagnostics.report(warning);
        }
        for warning in self.sample_warnings.values() {
            diagnostics.report(warning.clone());
        }
        diagnostics.summary()
    }

    fn publish_status(&self) {
        let warning = self.warning_summary();
        {
            let mut status = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            status.warning = warning.clone();
            status.indexed = self.contests.len();
            status.registered = self.installed.len();
        }
        for contest in self.contests.values() {
            let _ = contest
                .results
                .send(Message::WorkspaceWatchWarning(warning.clone()));
        }
    }
}

#[derive(Clone, Default)]
struct Diagnostics {
    first: Option<String>,
    count: usize,
}

impl Diagnostics {
    fn report(&mut self, message: String) {
        self.count += 1;
        self.first.get_or_insert(message);
    }

    fn summary(self) -> Option<String> {
        self.first
            .map(|first| format!("Workspace watch ({}): {first}", self.count))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    mod macos_regression;
    mod run_order;

    use super::*;
    use crate::model::{Problem, Sample};
    use crate::tui::app::{CaseVerdict, RunPhase, UserInputState, WatchApp};
    use crate::tui::message::RunKind;
    use std::fs;
    #[cfg(windows)]
    use std::process::Command as ProcessCommand;

    fn config(root: &Path, content: &str) {
        fs::write(
            root.join(".atc-workspace.toml"),
            format!("version = 1\n{content}"),
        )
        .unwrap();
    }

    fn fixture(root: &Path, id: &str, samples: bool) -> Contest {
        let contest = Contest {
            contest_id: id.into(),
            problems: vec![Problem {
                index: "A".into(),
                title: "Problem A".into(),
                task_id: format!("{id}_a"),
                url: format!("https://atcoder.jp/contests/{id}/tasks/{id}_a"),
                sample_count: usize::from(samples),
            }],
        };
        let directory = root.join(id);
        workspace::save_metadata(&directory, &contest).unwrap();
        if samples {
            workspace::save_samples(
                &directory,
                &contest.problems[0],
                &[Sample {
                    input: format!("expected-{id}\n"),
                    output: format!("expected-{id}\n"),
                }],
            )
            .unwrap();
        }
        contest
    }

    #[track_caller]
    fn wait_for<T>(mut read: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(value) = read() {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "Workspace watcher did not reach expected state"
            );
            thread::sleep(Duration::from_millis(15));
        }
    }

    fn start(root: &Path, config: RunnerConfig) -> (Arc<RunWorker>, WorkspaceWatcher) {
        let worker = Arc::new(RunWorker::start_workspace().unwrap());
        let watcher = WorkspaceWatcher::start(
            root,
            config,
            worker.clone(),
            DebuggedSource::default(),
            &WorkspaceWatchSlot::default(),
        )
        .unwrap();
        watcher.wait_initialized_for_test().unwrap();
        (worker, watcher)
    }

    fn stop(worker: Arc<RunWorker>, watcher: WorkspaceWatcher) {
        watcher.stop().unwrap();
        Arc::into_inner(worker)
            .expect("watcher joined before worker shutdown")
            .stop_and_join()
            .unwrap();
    }

    fn stepped_index(root: &Path) -> WatchIndex {
        stepped_index_with(root, Arc::new(RunWorker::start_workspace().unwrap()))
    }

    fn stepped_index_with(root: &Path, worker: Arc<RunWorker>) -> WatchIndex {
        let mut index = WatchIndex::new(
            std::path::absolute(root).unwrap(),
            workspace::contest_directory_identity(root).unwrap(),
            RunnerConfig::default(),
            worker,
            WorkspaceFileWatcher::new().unwrap(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(WatchStatus::default())),
        );
        index.initialize().unwrap();
        index.complete_initialization();
        index.file_watcher.drop_notifications();
        #[cfg(target_os = "macos")]
        index.file_watcher.isolate_callbacks_for_test();
        index
    }

    /// One turn, then the sample checks that its saves wait for.
    fn step(index: &mut WatchIndex, command: Option<Command>) {
        step_unsettled(index, command);
        index.settle_admissions();
    }

    /// One turn. Saves that wait for a sample check stay waiting.
    fn step_unsettled(index: &mut WatchIndex, command: Option<Command>) {
        let mut periodic = Instant::now() + RECONCILE_INTERVAL;
        let mut manifest_poll = Instant::now() + MANIFEST_POLL;
        index
            .run_turn(command, &mut periodic, &mut manifest_poll)
            .unwrap();
    }

    fn finish_pass(index: &mut WatchIndex) {
        for _ in 0..=index.sources.len() {
            if index.recovery.is_none() {
                return;
            }
            step(index, None);
        }
        panic!("recovery cursor failed to finish");
    }

    fn populate(root: &Path) -> Contest {
        config(root, "");
        for i in 1000..1039 {
            fixture(root, &format!("abc{i}"), false);
        }
        fixture(root, "abc1039", false)
    }

    fn observed(path: &Path) -> PathBuf {
        watcher::watch_directory(path.parent().unwrap())
            .unwrap()
            .join(path.file_name().unwrap())
    }

    #[test]
    fn startup_indexes_all_candidates_and_reuses_manifest_attributes_on_reconcile() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc483", true);
        let destination = root.join("abc483");
        let python = destination.join("A.py");
        fs::write(&python, "print(42)\n").unwrap();
        let mut index = stepped_index(root);
        let (generation, _) = index.prepare_and_open(&destination, &contest).unwrap();
        assert_eq!(index.sources.len(), 2);
        for (path, language, exists) in [
            (python, Language::Python, true),
            (destination.join("A.cpp"), Language::Cpp, false),
        ] {
            let item = &index.sources[&observed(&path)];
            assert_eq!(item.path, path);
            assert_eq!(item.target, generation.scope().target("abc483_a"));
            assert_eq!(item.name.language(), language);
            assert_eq!(item.stamp.is_some(), exists);
        }
        index.reconcile(None).unwrap();
        index.complete_initialization();
        assert!(index.manifests[&destination] == workspace::watch_manifest_stamp(&destination));
        assert_eq!(
            index
                .prepare_and_open(&destination, &contest)
                .unwrap()
                .0
                .scope(),
            generation.scope()
        );
    }

    #[test]
    fn diagnosis_rejects_invalid_or_differently_owned_manifests() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let healthy = fixture(root, "abc483", false);
        fixture(root, "abc484", true);
        let mut wrong_owner = fixture(root, "abc485", false);
        wrong_owner.contest_id = "abc486".into();
        wrong_owner.problems[0].task_id = "abc486_a".into();
        wrong_owner.problems[0].url = "https://atcoder.jp/contests/abc486/tasks/abc486_a".into();
        fs::write(root.join("abc484/.atc/contest.toml"), "version = [invalid").unwrap();
        workspace::save_metadata(&root.join("abc485"), &wrong_owner).unwrap();

        let mut index = stepped_index(root);
        assert!(
            index
                .prepare_and_open(&root.join("abc483"), &healthy)
                .is_ok()
        );
        assert_eq!(index.contests.len(), 1);
        assert_eq!(index.sources.len(), 2);
        assert!(index.status.lock().unwrap().warning.is_some());
    }

    #[test]
    fn registration_rechecks_diagnosed_manifest_and_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc483", false);
        let destination = root.join("abc483");
        let route = ExplicitContestRoute::resolve(root, "abc483").unwrap();
        let (diagnosed, snapshot) = diagnose_watch_contest(&route, "abc483").unwrap().unwrap();
        assert_eq!(diagnosed, contest);
        let marker = destination.join(".atc/contest.toml");
        let content = fs::read_to_string(&marker).unwrap();
        fs::write(&marker, format!("{content}\n# updated after diagnosis\n")).unwrap();
        let outcome = RunContext::from_watch_route(
            root,
            route,
            &diagnosed,
            snapshot,
            RunnerConfig::default(),
        );
        assert!(matches!(outcome, Err(error) if error.kind() == io::ErrorKind::Interrupted));

        let route = ExplicitContestRoute::resolve(root, "abc483").unwrap();
        let (diagnosed, snapshot) = diagnose_watch_contest(&route, "abc483").unwrap().unwrap();
        let original = root.join("original");
        fs::rename(&destination, &original).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::rename(original.join(".atc"), destination.join(".atc")).unwrap();
        let outcome = RunContext::from_watch_route(
            root,
            route,
            &diagnosed,
            snapshot,
            RunnerConfig::default(),
        );
        assert!(matches!(outcome, Err(error) if error.kind() == io::ErrorKind::Interrupted));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn watch_diagnosis_rejects_redirected_manifest_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let route = ExplicitContestRoute::resolve(root, "abc483").unwrap();
        let marker = route.destination.join(".atc");
        let moved = root.join("actual-marker");
        fs::rename(&marker, &moved).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&moved, &marker).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;

            let result = ProcessCommand::new("cmd")
                .args(["/d", "/c"])
                .raw_arg(r#"mklink /J "%ATC_TEST_JUNCTION%" "%ATC_TEST_JUNCTION_TARGET%""#)
                .env("ATC_TEST_JUNCTION", &marker)
                .env("ATC_TEST_JUNCTION_TARGET", &moved)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        let outcome = diagnose_watch_contest(&route, "abc483");
        assert!(matches!(outcome, Err(error) if error.kind() == io::ErrorKind::InvalidInput));
        assert!(moved.join("contest.toml").is_file());
    }

    /// Initializes like `WorkspaceWatcher::start` and calls `hook` at each startup point.
    #[cfg(not(target_os = "macos"))]
    fn start_index_with(
        root: &Path,
        configure: impl FnOnce(&mut WatchIndex),
        hook: impl FnMut(StartupPoint<'_>, &WorkspaceFileWatcher) + Send + 'static,
    ) -> WatchIndex {
        let mut index = WatchIndex::new(
            std::path::absolute(root).unwrap(),
            workspace::contest_directory_identity(root).unwrap(),
            RunnerConfig::default(),
            Arc::new(RunWorker::start_workspace().unwrap()),
            WorkspaceFileWatcher::new().unwrap(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(WatchStatus::default())),
        );
        configure(&mut index);
        index.startup_hook = Some(Box::new(hook));
        index.initialize().unwrap();
        index.complete_initialization();
        index.startup_hook = None;
        index
    }

    /// Calls `act` once, at the first point that `at` selects.
    #[cfg(not(target_os = "macos"))]
    fn once_at(
        at: fn(StartupPoint<'_>) -> bool,
        act: impl FnOnce(&WorkspaceFileWatcher) + Send + 'static,
    ) -> impl FnMut(StartupPoint<'_>, &WorkspaceFileWatcher) + Send + 'static {
        let mut act = Some(act);
        move |point, watcher| {
            if at(point)
                && let Some(act) = act.take()
            {
                act(watcher);
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn registered(point: StartupPoint<'_>) -> bool {
        matches!(point, StartupPoint::Registered)
    }

    #[cfg(not(target_os = "macos"))]
    fn baselines_taken(point: StartupPoint<'_>) -> bool {
        matches!(point, StartupPoint::BaselineTaken)
    }

    /// Admits the native notifications received for `paths` as one production batch.
    #[cfg(not(target_os = "macos"))]
    fn admit_received(index: &mut WatchIndex, paths: &[&Path]) {
        for path in paths {
            index.file_watcher.wait_received_for_test(&observed(path));
        }
        let batch = index
            .file_watcher
            .take_ready_at(Instant::now() + Duration::from_secs(1))
            .unwrap();
        index.process(batch).unwrap();
        index.settle_admissions();
    }

    /// Waits for a probe written after every earlier change in `directory`. One directory's
    /// changes are reported in order, so its earlier notifications were admitted as well.
    /// Use once per index: the probe flag is not reset.
    #[cfg(not(target_os = "macos"))]
    fn drain_directory(index: &mut WatchIndex, directory: &Path) {
        fs::write(directory.join(watcher::PROBE_NAME_FOR_TEST), "probe").unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(batch) = index
                .file_watcher
                .take_ready_at(Instant::now() + Duration::from_secs(1))
            {
                index.process(batch).unwrap();
                index.settle_admissions();
            }
            if index.file_watcher.probe_drained_for_test() {
                return;
            }
            assert!(Instant::now() < deadline, "probe was not delivered");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Loses every notification for earlier changes in `directory`, like a backend overflow.
    /// One write can be reported more than once, so first wait for a later probe there.
    #[cfg(not(target_os = "macos"))]
    fn lose_directory_notifications(watcher: &WorkspaceFileWatcher, directory: &Path) {
        fs::write(directory.join(watcher::PROBE_NAME_FOR_TEST), "probe").unwrap();
        watcher.wait_probe_for_test();
        watcher.lose_received_for_test();
    }

    /// A complete periodic fingerprint pass.
    fn periodic_pass(index: &mut WatchIndex) {
        index.recovery_requested = true;
        while index.has_recovery_work() {
            index.advance_recovery(SourceEvent::Recovery).unwrap();
        }
        index.settle_admissions();
    }

    fn latest(index: &WatchIndex) -> SaveReceipt {
        index.status.lock().unwrap().latest_save.clone().unwrap()
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_reads_each_source_once_and_runs_nothing_without_a_save() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        fs::write(root.join("abc483/A.py"), "print(1)\n").unwrap();
        fs::write(root.join("abc480/A.cpp"), "int main() {}\n").unwrap();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let seen = reads.clone();
        let mut index = start_index_with(
            root,
            |_| {},
            move |point, _| {
                if let StartupPoint::Baseline(path) = point {
                    seen.lock().unwrap().push(path.to_path_buf());
                }
            },
        );
        let mut reads = reads.lock().unwrap().clone();
        reads.sort();
        let indexed: Vec<_> = index.sources.keys().cloned().collect();
        assert_eq!(reads, indexed, "each source has exactly one baseline read");
        assert_eq!(
            index
                .sources
                .values()
                .filter(|source| source.stamp.is_some())
                .count(),
            2
        );
        assert!(
            !index.has_recovery_work(),
            "no pass over all sources before Ready"
        );
        drain_directory(&mut index, &root.join("abc483"));
        assert_eq!(accepted(&index), 0);
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 0);
    }

    /// Before P2 the pre-Ready pass recovered this write. Registration now precedes the
    /// baseline, so the write is an ordinary notification and is admitted once.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_recovers_a_save_between_registration_and_ready() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let path = root.join("abc483/A.py");
        fs::write(&path, "print(41)\n").unwrap();
        let written = path.clone();
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(baselines_taken, move |_| {
                fs::write(&written, "print(42)\n").unwrap()
            }),
        );
        assert_eq!(accepted(&index), 0, "nothing runs before Ready");
        admit_received(&mut index, &[&path]);
        let saved = latest(&index);
        assert_eq!(saved.sequence, 1);
        assert_eq!(saved.target.scope.contest_id(), "abc483");
        assert_eq!(saved.origin, SaveOrigin::Notification);
        let saves = SaveReceipts(index.status.clone());
        assert_eq!(saves.latest_after(0).0.unwrap().sequence, 1);
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 1, "the pass does not admit it again");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_runs_saves_made_before_and_during_baselines_as_notifications() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let registered_save = root.join("abc480/A.py");
        let during = [root.join("abc483/A.cpp"), root.join("abc483/A.py")];
        let early = observed(&registered_save);
        // Each baseline already contains its write, which must not hide the notification.
        let mut index = start_index_with(root, |_| {}, {
            let mut read = Vec::<PathBuf>::new();
            let mut registered = Some(early);
            move |point, _| match point {
                StartupPoint::Registered => {
                    if let Some(path) = registered.take() {
                        fs::write(path, "print('registered')\n").unwrap();
                    }
                }
                StartupPoint::Baseline(path) if path.parent().unwrap().ends_with("abc483") => {
                    match read.len() {
                        // Written just before its own baseline read.
                        0 => fs::write(path, "first\n").unwrap(),
                        // Written after the first source's baseline read.
                        1 => fs::write(&read[0], "first, again\n").unwrap(),
                        _ => {}
                    }
                    read.push(path.to_path_buf());
                }
                _ => {}
            }
        });
        let candidates: Vec<_> = index
            .sources
            .keys()
            .filter(|path| path.parent().unwrap().ends_with("abc483"))
            .cloned()
            .collect();
        assert_eq!(candidates, during.each_ref().map(|path| observed(path)));
        admit_received(&mut index, &[&registered_save, &during[0]]);
        let saves = SaveReceipts(index.status.clone());
        assert_eq!(accepted(&index), 2, "{}", saves.describe_for_test());
        assert_eq!(latest(&index).origin, SaveOrigin::Notification);
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 2);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_runs_same_content_atomic_and_recreated_saves_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        for id in ["abc483", "abc480", "abc478"] {
            fixture(root, id, false);
            fs::write(root.join(id).join("A.py"), "print(0)\n").unwrap();
        }
        let same = root.join("abc483/A.py");
        let atomic = root.join("abc480/A.py");
        let recreated = root.join("abc478/A.py");
        let (s, a, r) = (observed(&same), observed(&atomic), observed(&recreated));
        let mut index = start_index_with(
            root,
            |_| {},
            move |point, _| match point {
                StartupPoint::Registered => {
                    // An editor's atomic save: a temporary file renamed over the source.
                    let temporary = a.with_file_name("A.py.tmp");
                    fs::write(&temporary, "print(1)\n").unwrap();
                    fs::rename(&temporary, &a).unwrap();
                    fs::remove_file(&r).unwrap();
                }
                StartupPoint::BaselineTaken => {
                    // The same bytes as the baseline.
                    fs::write(&s, "print(0)\n").unwrap();
                    fs::write(&r, "print(0)\n").unwrap();
                }
                _ => {}
            },
        );
        admit_received(&mut index, &[&same, &atomic, &recreated]);
        let saves = SaveReceipts(index.status.clone());
        assert_eq!(accepted(&index), 3, "{}", saves.describe_for_test());
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 3);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_saves_keep_their_order_and_the_latest_is_the_view_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let first = root.join("abc483/A.py");
        let last = root.join("abc480/A.py");
        let (f, l) = (observed(&first), observed(&last));
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(registered, move |watcher| {
                fs::write(&f, "print(1)\n").unwrap();
                watcher.wait_received_for_test(&f);
                fs::write(&l, "print(2)\n").unwrap();
                watcher.wait_received_for_test(&l);
            }),
        );
        admit_received(&mut index, &[&first, &last]);
        assert_eq!(accepted(&index), 2);
        let saves = SaveReceipts(index.status.clone());
        let candidate = saves.latest_after(0).0.unwrap();
        assert_eq!(candidate.sequence, 2);
        assert_eq!(candidate.target.scope.contest_id(), "abc480");
        assert_eq!(candidate.origin, SaveOrigin::Notification);
        assert!(!saves.is_current(1));
        assert!(saves.is_current(2));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_notification_lost_after_the_baseline_is_recovered_without_switching() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let path = root.join("abc483/A.py");
        let written = observed(&path);
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(baselines_taken, move |watcher| {
                fs::write(&written, "print(1)\n").unwrap();
                lose_directory_notifications(watcher, written.parent().unwrap());
            }),
        );
        drain_directory(&mut index, &root.join("abc483"));
        assert_eq!(accepted(&index), 0);
        periodic_pass(&mut index);
        let recovered = latest(&index);
        assert_eq!(recovered.sequence, 1);
        assert_eq!(recovered.origin, SaveOrigin::Reconciliation);
        let saves = SaveReceipts(index.status.clone());
        assert!(
            saves.latest_after(0).0.is_none(),
            "recovery does not switch the view"
        );

        // A late notification of the recovered write is not admitted again.
        notify(&mut index, &path);
        assert_eq!(accepted(&index), 1);
        // A same-content resave with a new write time is a new save.
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "print(1)\n").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before + Duration::from_secs(2))
            .unwrap();
        notify(&mut index, &path);
        assert_eq!(accepted(&index), 2);
        assert_eq!(saves.latest_after(0).0.unwrap().sequence, 2);
    }

    /// The documented boundary: the baseline is the starting state. A write before it whose
    /// notification is lost is not recovered, like any write before the baseline in the
    /// earlier baseline-first order.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_notification_lost_before_the_baseline_leaves_the_write_as_the_start_state() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let path = root.join("abc483/A.py");
        let written = observed(&path);
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(registered, move |watcher| {
                fs::write(&written, "print(1)\n").unwrap();
                lose_directory_notifications(watcher, written.parent().unwrap());
            }),
        );
        drain_directory(&mut index, &root.join("abc483"));
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 0);
        fs::write(&path, "print(2)\n").unwrap();
        admit_received(&mut index, &[&path]);
        assert_eq!(accepted(&index), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_notification_is_left_to_its_batch_by_an_earlier_pass() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let path = root.join("abc483/A.py");
        let written = observed(&path);
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(baselines_taken, move |watcher| {
                fs::write(&written, "print(1)\n").unwrap();
                watcher.wait_received_for_test(&written);
            }),
        );
        // The pass reaches the path while its notification waits in the fixed window.
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 0);
        admit_received(&mut index, &[]);
        assert_eq!(latest(&index).origin, SaveOrigin::Notification);
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_notification_of_a_replaced_generation_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let mut contest = fixture(root, "abc483", false);
        let destination = root.join("abc483");
        let path = destination.join("A.py");
        let written = observed(&path);
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(baselines_taken, move |watcher| {
                fs::write(&written, "print(1)\n").unwrap();
                watcher.wait_received_for_test(&written);
                // A Migrate or manifest edit by another process during initialization.
                contest.problems[0].title = "Renamed".into();
                workspace::save_metadata(&destination, &contest).unwrap();
            }),
        );
        let old = index.contests["abc483"].results.clone();
        admit_received(&mut index, &[]);
        assert_eq!(accepted(&index), 0, "the old generation does not run");
        index.reconcile(None).unwrap();
        index.complete_initialization();
        assert!(!old.is_registered(), "the old generation is retired");
        assert!(index.contests["abc483"].results.is_registered());
        periodic_pass(&mut index);
        assert_eq!(
            accepted(&index),
            0,
            "the new generation starts from the write"
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_registration_failure_is_reported_and_recovered_by_the_periodic_pass() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let refused =
            watcher::watch_directory(&std::path::absolute(root.join("abc480")).unwrap()).unwrap();
        let mut index = start_index_with(
            root,
            |index| {
                index.refused_registrations.insert(refused.clone());
            },
            |_, _| {},
        );
        assert!(warning(&index).contains("registration refused for test"));
        assert!(!index.installed.contains_key(&refused));
        assert!(
            index.contests.contains_key("abc480"),
            "the contest stays indexed"
        );
        let path = root.join("abc480/A.py");
        fs::write(&path, "print(1)\n").unwrap();
        periodic_pass(&mut index);
        let recovered = latest(&index);
        assert_eq!(recovered.target.scope.contest_id(), "abc480");
        assert_eq!(recovered.origin, SaveOrigin::Reconciliation);

        index.refused_registrations.clear();
        index.reconcile(None).unwrap();
        index.complete_initialization();
        assert!(index.installed.contains_key(&refused));
        assert!(
            index.recovery_requested,
            "a new registration is followed by a pass"
        );
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 1);
        fs::write(&path, "print(2)\n").unwrap();
        admit_received(&mut index, &[&path]);
        assert_eq!(accepted(&index), 2);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn stop_during_baselines_ends_initialization_and_releases_generations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let stop = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(Mutex::new(0));
        let mut index = start_index_with(root, |index| index.stop = stop.clone(), {
            let stop = stop.clone();
            let reads = reads.clone();
            move |point, _| {
                if let StartupPoint::Baseline(_) = point {
                    *reads.lock().unwrap() += 1;
                    stop.store(true, Ordering::Release);
                }
            }
        });
        assert_eq!(*reads.lock().unwrap(), 1, "no baseline is read after stop");
        assert!(index.sources.len() > 1);
        let results: Vec<_> = index
            .contests
            .values()
            .map(|contest| contest.results.clone())
            .collect();
        let (_commands, inbox) = mpsc::channel();
        index.run(&inbox).unwrap();
        index.retire_all().unwrap();
        assert!(index.contests.is_empty() && index.sources.is_empty());
        assert!(results.iter().all(|results| !results.is_registered()));
        assert_eq!(accepted(&index), 0);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn startup_saves_still_pass_the_deferred_sample_check() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", true);
        fixture(root, "abc480", true);
        break_samples(root, "abc480", BrokenSample::InvalidUtf8);
        let healthy = root.join("abc483/A.py");
        let broken = root.join("abc480/A.py");
        let (h, b) = (observed(&healthy), observed(&broken));
        let mut index = start_index_with(
            root,
            |_| {},
            once_at(registered, move |_| {
                fs::write(&h, "print(1)\n").unwrap();
                fs::write(&b, "print(1)\n").unwrap();
            }),
        );
        assert!(!verified(&index, "abc483") && !verified(&index, "abc480"));
        admit_received(&mut index, &[&healthy, &broken]);
        assert_eq!(accepted(&index), 1);
        assert_eq!(latest(&index).target.scope.contest_id(), "abc483");
        assert!(verified(&index, "abc483"));
        let message = warning(&index);
        assert!(message.contains("abc480") && message.contains("saves are not run"));
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 1);
    }

    #[test]
    fn recovery_yields_to_open_and_ready_batches_under_continuous_load() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let contest = populate(root);
        let mut index = stepped_index(root);
        let saves = SaveReceipts(index.status.clone());
        let destination = root.join(&contest.contest_id);
        let ordinary = observed(&destination.join("A.py"));
        let epoch = index.sources[&ordinary].epoch;
        for entry in index.sources.values().filter(|entry| {
            entry.name.language() == Language::Python
                && entry.target.scope.contest_id() != contest.contest_id
        }) {
            fs::write(&entry.path, "pass\n").unwrap();
        }
        index.recovery_requested = true;
        for turn in 1..=index.sources.len() {
            fs::write(&ordinary, format!("# save {turn}\n")).unwrap();
            index.file_watcher.record_source_for_test(
                &ordinary,
                epoch,
                Instant::now() - Duration::from_secs(1),
            );
            let (reply, result) = mpsc::channel();
            step(
                &mut index,
                Some(Command::Open {
                    destination: destination.clone(),
                    contest: contest.clone(),
                    reply,
                }),
            );
            let (generation, _) = result.try_recv().unwrap().unwrap().registration;
            assert_eq!(generation.scope().contest_id(), contest.contest_id);
            let (notification, pending) = saves.latest_after(0);
            assert!(!pending);
            let notification = notification.unwrap();
            assert_eq!(notification.target.scope, *generation.scope());
            assert_eq!(notification.origin, SaveOrigin::Notification);
            if turn == 1 {
                assert!(
                    index.recovery.is_some(),
                    "one turn must yield with work left"
                );
                if let Some(recovered) = index.status.lock().unwrap().latest_save.as_ref()
                    && recovered.origin == SaveOrigin::Reconciliation
                {
                    assert!(recovered.sequence > notification.sequence);
                }
            }
            if !index.has_recovery_work() {
                assert_eq!(saves.accepted_sequence(), 39 + turn as u64);
                return;
            }
        }
        panic!("commands and saves prevented recovery from finishing");
    }

    #[test]
    fn recovery_leaves_a_pending_save_for_its_fixed_notification_window() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        populate(root);
        let mut index = stepped_index(root);
        let saves = SaveReceipts(index.status.clone());
        index.recovery_requested = true;
        step(&mut index, None);
        let path = observed(&root.join("abc1039/A.py"));
        assert!(index.recovery.as_ref().unwrap().after.as_ref().unwrap() < &path);
        fs::write(&path, "pass\n").unwrap();
        let stamp = Instant::now() + Duration::from_secs(10);
        index
            .file_watcher
            .record_source_for_test(&path, index.sources[&path].epoch, stamp);
        finish_pass(&mut index);
        assert_eq!(saves.accepted_sequence(), 0);
        assert!(
            index
                .file_watcher
                .take_ready_at(stamp + Duration::from_millis(149))
                .is_none()
        );
        let ready = index
            .file_watcher
            .take_ready_at(stamp + Duration::from_millis(150))
            .unwrap();
        index.process(ready).unwrap();
        index.settle_admissions();
        assert_eq!(
            saves.latest_after(0).0.unwrap().origin,
            SaveOrigin::Notification
        );
        index.recovery_requested = true;
        step(&mut index, None);
        finish_pass(&mut index);
        assert_eq!(saves.accepted_sequence(), 1);
    }

    #[test]
    fn rescans_during_a_pass_coalesce_and_revisit_the_completed_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        populate(root);
        let mut index = stepped_index(root);
        let saves = SaveReceipts(index.status.clone());
        index.recovery_requested = true;
        step(&mut index, None);
        let after = index.recovery.as_ref().unwrap().after.clone();
        let first = index.sources.first_key_value().unwrap().1.path.clone();
        fs::write(first, "int main() {}\n").unwrap();
        fs::write(root.join("abc1039/A.py"), "pass\n").unwrap();
        for _ in 0..3 {
            index
                .process(WorkspaceBatch {
                    paths: Vec::new(),
                    reconcile: false,
                    rescan: true,
                    synthetic: true,
                    recover: false,
                    error: None,
                    peak_paths: 0,
                })
                .unwrap();
            index.file_watcher.drop_notifications();
            assert_eq!(index.recovery.as_ref().unwrap().after, after);
        }
        finish_pass(&mut index);
        assert!(index.recovery_requested);
        assert_eq!(saves.accepted_sequence(), 1);
        step(&mut index, None);
        finish_pass(&mut index);
        assert!(!index.has_recovery_work());
        assert_eq!(saves.accepted_sequence(), 2);
        assert!(saves.latest_after(0).0.is_none());
    }

    #[test]
    fn a_resumed_pass_rejects_refreshed_deleted_and_moved_registrations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut refreshed = populate(root);
        let mut index = stepped_index(root);
        let saves = SaveReceipts(index.status.clone());
        let destination = root.join(&refreshed.contest_id);
        let path = observed(&destination.join("A.py"));
        let old_epoch = index.sources[&path].epoch;
        let (old, old_results) = index.prepare_and_open(&destination, &refreshed).unwrap();
        index.recovery_requested = true;
        step(&mut index, None);
        let (reply, result) = mpsc::channel();
        index.handle(Command::Pause {
            id: refreshed.contest_id.clone(),
            reply,
        });
        result.try_recv().unwrap().unwrap();
        assert!(old_results.attach(mpsc::channel().0).is_err());

        refreshed.problems[0].title = "Refreshed".into();
        workspace::save_metadata(&destination, &refreshed).unwrap();
        fs::write(root.join("abc1037/A.py"), "pass\n").unwrap();
        fs::write(root.join("abc1038/A.py"), "pass\n").unwrap();
        fs::remove_dir_all(root.join("abc1037")).unwrap();
        fs::rename(root.join("abc1038"), root.join("moved")).unwrap();
        let (reply, result) = mpsc::channel();
        index.handle(Command::Resume {
            id: refreshed.contest_id.clone(),
            reply,
        });
        result.try_recv().unwrap().unwrap();
        let (new, _) = index.prepare_and_open(&destination, &refreshed).unwrap();
        // The open installs the new sources' interests. Only the passes admit below.
        index.file_watcher.drop_notifications();
        assert_ne!(old.scope(), new.scope());
        assert!(index.sources[&path].epoch > old_epoch);
        fs::write(&path, "pass\n").unwrap();
        index
            .process(WorkspaceBatch {
                paths: vec![notified_path(path, old_epoch)],
                reconcile: false,
                rescan: false,
                synthetic: true,
                recover: false,
                error: None,
                peak_paths: 0,
            })
            .unwrap();
        finish_pass(&mut index);
        assert_eq!(
            saves.accepted_sequence(),
            0,
            "{}",
            saves.describe_for_test()
        );
        index.recovery_requested = true;
        step(&mut index, None);
        finish_pass(&mut index);
        let receipt = index.status.lock().unwrap().latest_save.clone().unwrap();
        assert_eq!(receipt.target.scope, *new.scope());
        assert_eq!(receipt.sequence, 1);
        assert_eq!(receipt.origin, SaveOrigin::Reconciliation);
    }

    #[test]
    fn stop_at_a_slice_boundary_discards_work_before_retiring_the_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let contest = populate(root);
        let mut index = stepped_index(root);
        let saves = SaveReceipts(index.status.clone());
        let destination = root.join(&contest.contest_id);
        let (_, results) = index.prepare_and_open(&destination, &contest).unwrap();
        index.recovery_requested = true;
        step(&mut index, None);
        assert!(index.recovery.is_some());
        fs::write(destination.join("A.py"), "pass\n").unwrap();
        let (reply, result) = mpsc::channel();
        index.stop.store(true, Ordering::Release);
        step(
            &mut index,
            Some(Command::Open {
                destination,
                contest,
                reply,
            }),
        );
        assert!(matches!(
            result.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        index.retire_all().unwrap();
        assert!(results.attach(mpsc::channel().0).is_err());
        assert_eq!(saves.accepted_sequence(), 0);
    }

    #[derive(Clone, Copy, Debug)]
    enum BrokenSample {
        Missing,
        InvalidUtf8,
        NonRegular,
        Link,
    }

    const BROKEN_SAMPLES: [BrokenSample; 4] = [
        BrokenSample::Missing,
        BrokenSample::InvalidUtf8,
        BrokenSample::NonRegular,
        BrokenSample::Link,
    ];

    /// A directory junction on Windows and a symbolic link on Unix.
    #[cfg(any(unix, windows))]
    fn link_to(link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;

            let result = ProcessCommand::new("cmd")
                .args(["/d", "/c"])
                .raw_arg(r#"mklink /J "%ATC_TEST_JUNCTION%" "%ATC_TEST_JUNCTION_TARGET%""#)
                .env("ATC_TEST_JUNCTION", link)
                .env("ATC_TEST_JUNCTION_TARGET", target)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }

    fn break_samples(root: &Path, id: &str, kind: BrokenSample) {
        let problem = root.join(id).join("tests/A");
        let output = problem.join("sample-1.out");
        match kind {
            BrokenSample::Missing => fs::remove_file(output).unwrap(),
            BrokenSample::InvalidUtf8 => {
                fs::write(problem.join("sample-1.in"), [0xff, 0xfe, b'\n']).unwrap();
            }
            BrokenSample::NonRegular => {
                fs::remove_file(&output).unwrap();
                fs::create_dir(&output).unwrap();
            }
            BrokenSample::Link => {
                // A link to valid text outside the contest must not be followed.
                let outside = root.join(format!("{id}-outside"));
                fs::create_dir(&outside).unwrap();
                fs::write(outside.join("sample-1.out"), format!("expected-{id}\n")).unwrap();
                fs::remove_file(&output).unwrap();
                #[cfg(unix)]
                link_to(&output, &outside.join("sample-1.out"));
                #[cfg(windows)]
                link_to(&output, &outside);
            }
        }
    }

    fn repair_samples(root: &Path, contest: &Contest) {
        let directory = root.join(&contest.contest_id);
        let problem = directory.join("tests/A");
        let output = problem.join("sample-1.out");
        if fs::symlink_metadata(&output).is_ok_and(|metadata| metadata.is_symlink()) {
            #[cfg(unix)]
            fs::remove_file(&output).unwrap();
            #[cfg(windows)]
            fs::remove_dir(&output).unwrap();
        }
        fs::remove_dir_all(&problem).unwrap();
        let id = &contest.contest_id;
        workspace::save_samples(
            &directory,
            &contest.problems[0],
            &[Sample {
                input: format!("expected-{id}\n"),
                output: format!("expected-{id}\n"),
            }],
        )
        .unwrap();
    }

    /// One notification batch for `path`, then the sample check that the save waits for.
    fn notify(index: &mut WatchIndex, path: &Path) {
        notify_unsettled(index, path);
        index.settle_admissions();
    }

    fn notify_unsettled(index: &mut WatchIndex, path: &Path) {
        let observed = observed(path);
        let epoch = index.sources[&observed].epoch;
        index
            .process(WorkspaceBatch {
                paths: vec![notified_path(observed, epoch)],
                reconcile: false,
                rescan: false,
                synthetic: true,
                recover: false,
                error: None,
                peak_paths: 0,
            })
            .unwrap();
    }

    fn topology_notification(index: &mut WatchIndex) {
        index
            .process(WorkspaceBatch {
                paths: Vec::new(),
                reconcile: true,
                rescan: false,
                synthetic: true,
                recover: false,
                error: None,
                peak_paths: 0,
            })
            .unwrap();
        // The turns that follow index what the reconciliation found.
        index.complete_initialization();
    }

    fn accepted(index: &WatchIndex) -> u64 {
        index.status.lock().unwrap().accepted
    }

    fn warning(index: &WatchIndex) -> String {
        index
            .status
            .lock()
            .unwrap()
            .warning
            .clone()
            .unwrap_or_default()
    }

    fn verified(index: &WatchIndex, id: &str) -> bool {
        index.contests[id].samples_verified()
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn registration_defers_sample_files_but_keeps_directory_and_tests_entry_checks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let healthy = fixture(root, "abc483", true);
        let broken = fixture(root, "abc480", true);
        break_samples(root, "abc480", BrokenSample::InvalidUtf8);
        fixture(root, "abc481", true);
        let tests = root.join("abc481/tests");
        let moved = root.join("abc481-tests");
        fs::rename(&tests, &moved).unwrap();
        link_to(&tests, &moved);

        let mut index = stepped_index(root);
        // Sample files are not read at registration. A linked tests entry still blocks it.
        assert!(index.contests.contains_key("abc483"));
        assert!(index.contests.contains_key("abc480"));
        assert!(!index.contests.contains_key("abc481"));
        assert!(warning(&index).contains("abc481"));
        assert!(!warning(&index).contains("abc480"));
        assert!(!verified(&index, "abc483") && !verified(&index, "abc480"));

        // Display attachment is a use of the contest: it applies the deferred check.
        assert!(
            index
                .prepare_and_open(&root.join("abc483"), &healthy)
                .is_ok()
        );
        assert!(verified(&index, "abc483"));
        let error = index
            .prepare_and_open(&root.join("abc480"), &broken)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("problem A has invalid samples"));
        assert!(!verified(&index, "abc480"));
        assert!(moved.join("A/sample-1.in").is_file());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn saves_in_a_contest_with_broken_samples_are_not_run_until_repaired() {
        for kind in BROKEN_SAMPLES {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            config(root, "");
            fixture(root, "abc483", true);
            let broken = fixture(root, "abc480", true);
            break_samples(root, "abc480", kind);
            let mut index = stepped_index(root);
            // This case injects every save explicitly; recovered backend interests must
            // not add a second copy of that callback during the asynchronous check.
            index.file_watcher.isolate_callbacks_for_test();
            let source = root.join("abc480/A.py");

            fs::write(&source, "print('broken')\n").unwrap();
            notify(&mut index, &source);
            assert_eq!(accepted(&index), 0, "{kind:?}");
            assert!(index.status.lock().unwrap().latest_save.is_none());
            let message = warning(&index);
            assert!(message.contains("abc480"), "{kind:?}: {message}");
            assert!(message.contains("saves are not run"), "{kind:?}: {message}");
            assert!(!verified(&index, "abc480"), "{kind:?}");

            // A periodic recovery pass treats the rejected write as the baseline.
            index.recovery_requested = true;
            finish_pass(&mut index);
            assert_eq!(accepted(&index), 0, "{kind:?}");

            // Other contests are unaffected.
            let other = root.join("abc483/A.py");
            fs::write(&other, "print('healthy')\n").unwrap();
            notify(&mut index, &other);
            assert_eq!(accepted(&index), 1, "{kind:?}");

            // A failed check is not cached. The next save after repair runs.
            repair_samples(root, &broken);
            fs::write(&source, "print('repaired')\n").unwrap();
            notify(&mut index, &source);
            assert_eq!(accepted(&index), 2, "{kind:?}");
            let latest = index.status.lock().unwrap().latest_save.clone().unwrap();
            assert_eq!(latest.target.scope.contest_id(), "abc480");
            assert!(!warning(&index).contains("abc480"), "{kind:?}");
            assert!(verified(&index, "abc480"), "{kind:?}");
        }
    }

    #[test]
    fn a_verified_generation_is_rechecked_after_topology_and_generation_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let mut contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let source = destination.join("A.py");
        let mut index = stepped_index(root);
        let (old, _) = index.prepare_and_open(&destination, &contest).unwrap();
        assert!(verified(&index, "abc480"));

        // Replacing `tests` is a topology notification for the contest directory.
        fs::rename(destination.join("tests"), root.join("old-tests")).unwrap();
        fs::create_dir_all(destination.join("tests/A")).unwrap();
        fs::write(destination.join("tests/A/sample-1.in"), "1\n").unwrap();
        topology_notification(&mut index);
        assert!(!verified(&index, "abc480"));
        fs::write(&source, "print('after replacement')\n").unwrap();
        notify(&mut index, &source);
        assert_eq!(accepted(&index), 0);
        assert!(warning(&index).contains("abc480"));

        // Refresh and Migrate rewrite the manifest. The new generation does not inherit
        // the old result: a manifest requiring two samples is rejected on first use.
        fs::remove_dir_all(destination.join("tests")).unwrap();
        fs::rename(root.join("old-tests"), destination.join("tests")).unwrap();
        contest.problems[0].sample_count = 2;
        workspace::save_metadata(&destination, &contest).unwrap();
        index.reconcile(None).unwrap();
        index.complete_initialization();
        assert!(!warning(&index).contains("abc480"));
        assert!(!verified(&index, "abc480"));
        let error = index
            .prepare_and_open(&destination, &contest)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("expected 2"));
        contest.problems[0].sample_count = 1;
        workspace::save_metadata(&destination, &contest).unwrap();
        index.reconcile(None).unwrap();
        index.complete_initialization();
        let (new, _) = index.prepare_and_open(&destination, &contest).unwrap();
        assert_ne!(new.scope(), old.scope());
        assert!(verified(&index, "abc480"));
    }

    #[test]
    fn a_sample_changed_after_verification_fails_its_run_instead_of_passing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let mut index = stepped_index(root);
        let (generation, results) = index.prepare_and_open(&destination, &contest).unwrap();
        let (mut app, _inbox) = display(&contest, generation, &results);

        // Sample files are not watched. The cached contest-level result admits the save,
        // and the run reloads and checks the selected problem's samples itself.
        break_samples(root, "abc480", BrokenSample::InvalidUtf8);
        let source = destination.join("A.py");
        fs::write(&source, "print('expected-abc480')\n").unwrap();
        notify(&mut index, &source);
        assert_eq!(accepted(&index), 1);
        let run = wait_for(|| {
            app.apply_execution_updates();
            let run = &app.current_problem().unwrap().run;
            matches!(run.phase, RunPhase::Failed | RunPhase::Finished).then(|| run.clone())
        });
        assert_eq!(run.phase, RunPhase::Failed, "changed samples must not pass");
        let error = run.error.as_deref().unwrap();
        assert!(error.to_ascii_lowercase().contains("utf-8"), "{error}");
    }

    #[test]
    fn attaching_once_checks_the_generation_and_supersedes_a_waiting_verdict() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        gate.hold("abc480");
        let source = destination.join("A.py");
        fs::write(&source, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &source);
        gate.wait_calls("abc480", 1);
        assert_eq!(accepted(&index), 0);
        let reads = workspace::sample_reads::under(root);
        index.prepare_and_open(&destination, &contest).unwrap();
        gate.wait_cancelled(1);
        assert_eq!(workspace::sample_reads::under(root), reads + 1);
        index.prepare_and_open(&destination, &contest).unwrap();
        assert_eq!(workspace::sample_reads::under(root), reads + 1);
        index.advance_admissions().unwrap();
        assert_eq!(accepted(&index), 1);
    }

    /// Contest-level sample health is decided when a generation is first checked. Sample
    /// files under `tests/<problem>/` are not watched, so corrupting problem B's sample later
    /// does not stop problem A, before or after periodic reconciliation. B's own run reloads
    /// and rejects its samples. This test uses only APIs that predate deferred checks.
    #[test]
    fn a_problem_still_runs_after_another_problems_sample_breaks_externally() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let problem = |index: &str| Problem {
            index: index.into(),
            title: format!("Problem {index}"),
            task_id: format!("abc480_{}", index.to_ascii_lowercase()),
            url: format!(
                "https://atcoder.jp/contests/abc480/tasks/abc480_{}",
                index.to_ascii_lowercase()
            ),
            sample_count: 1,
        };
        let contest = Contest {
            contest_id: "abc480".into(),
            problems: vec![problem("A"), problem("B")],
        };
        let destination = root.join("abc480");
        workspace::save_metadata(&destination, &contest).unwrap();
        for problem in &contest.problems {
            workspace::save_samples(
                &destination,
                problem,
                &[Sample {
                    input: format!("sample-{}\n", problem.index),
                    output: format!("sample-{}\n", problem.index),
                }],
            )
            .unwrap();
        }
        let mut index = WatchIndex::new(
            std::path::absolute(root).unwrap(),
            workspace::contest_directory_identity(root).unwrap(),
            python(),
            Arc::new(RunWorker::start_workspace().unwrap()),
            WorkspaceFileWatcher::new().unwrap(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(WatchStatus::default())),
        );
        index.initialize().unwrap();
        index.complete_initialization();
        index.file_watcher.drop_notifications();
        // Display attachment: every sample of every problem passes the contest-level check.
        let (generation, results) = index.prepare_and_open(&destination, &contest).unwrap();
        let (tx, _inbox) = mpsc::channel();
        let mut app = WatchApp::new_with_run_generation(
            &contest,
            generation,
            vec![1, 1],
            vec![None, None],
            vec![UserInputState::default(), UserInputState::default()],
        )
        .unwrap();
        app.attach_run_view(results.attach(tx).unwrap()).unwrap();

        // Corrupt only B's sample file. The manifest and `tests` entries are unchanged.
        fs::write(destination.join("tests/B/sample-1.in"), [0xff, 0xfe, b'\n']).unwrap();
        let save = |index: &mut WatchIndex, name: &str, text: &str| {
            let path = destination.join(name);
            fs::write(&path, text).unwrap();
            let observed = observed(&path);
            let epoch = index.sources[&observed].epoch;
            index
                .process(WorkspaceBatch {
                    paths: vec![notified_path(observed, epoch)],
                    reconcile: false,
                    rescan: false,
                    synthetic: true,
                    recover: false,
                    error: None,
                    peak_paths: 0,
                })
                .unwrap();
            index.settle_admissions();
        };
        let finished = |app: &mut WatchApp, problem: usize, after: u64| {
            app.select_problem(problem);
            wait_for(|| {
                app.apply_execution_updates();
                let run = &app.current_problem().unwrap().run;
                (run.id.is_some_and(|id| id > after)
                    && matches!(run.phase, RunPhase::Failed | RunPhase::Finished))
                .then(|| run.clone())
            })
        };

        save(&mut index, "A.py", "print(input())\n");
        assert_eq!(index.status.lock().unwrap().accepted, 1);
        let a = finished(&mut app, 0, 0);
        assert_eq!(a.phase, RunPhase::Finished);
        assert_eq!(a.cases[0].verdict, CaseVerdict::Accepted);

        // Periodic reconciliation and recovery revalidate route and manifest only.
        index.reconcile(None).unwrap();
        index.complete_initialization();
        index.recovery_requested = true;
        finish_pass(&mut index);
        save(&mut index, "A.py", "print(input())\n# again\n");
        assert_eq!(index.status.lock().unwrap().accepted, 2);
        let a = finished(&mut app, 0, a.id.unwrap());
        assert_eq!(a.phase, RunPhase::Finished);
        assert_eq!(a.cases[0].verdict, CaseVerdict::Accepted);

        // B's own run reloads its samples and fails instead of passing.
        save(&mut index, "B.py", "print(input())\n");
        assert_eq!(index.status.lock().unwrap().accepted, 3);
        let b = finished(&mut app, 1, 0);
        assert_eq!(b.phase, RunPhase::Failed);
        let error = b.error.as_deref().unwrap().to_ascii_lowercase();
        assert!(error.contains("utf-8"), "{error}");
    }

    fn python() -> RunnerConfig {
        RunnerConfig {
            python: crate::test_tools::python().into(),
            ..RunnerConfig::default()
        }
    }

    fn display(
        contest: &Contest,
        generation: RunGeneration,
        results: &RunResults,
    ) -> (WatchApp, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let mut app = WatchApp::new_with_run_generation(
            contest,
            generation,
            vec![contest.problems[0].sample_count],
            vec![None],
            vec![UserInputState::default()],
        )
        .unwrap();
        app.attach_run_view(results.attach(tx).unwrap()).unwrap();
        (app, rx)
    }

    #[test]
    fn native_save_runs_the_hidden_contest_source_and_samples_without_switching_view() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", true);
        let b = fixture(root, "abc480", true);
        fs::write(root.join("abc483/A.py"), "print('wrong contest')\n").unwrap();
        let (worker, watcher) = start(root, python());
        assert_eq!(watcher.status().indexed, 2);
        let (a_id, a_results) = watcher
            .attach_registration(&root.join("abc483"), &a)
            .unwrap();
        let (visible, inbox) = display(&a, a_id, &a_results);
        // The indexed source did not exist when the Workspace watcher was installed.
        fs::write(root.join("abc480/A.py"), "print('payload-abc480')\n").unwrap();
        let accepted = wait_for(|| watcher.status().latest_save);
        assert_eq!(accepted.target.scope.contest_id(), "abc480");
        assert_eq!(accepted.target.task_id.as_ref(), "abc480_a");
        assert_eq!(accepted.name.language(), Language::Python);
        // Cross-Contest Watch still names the primary source explicitly (dynamic names: M3).
        assert!(accepted.name.is_primary());
        assert_eq!(accepted.name.file_name(), "A.py");
        assert_eq!(accepted.sequence, 1);
        let (generation, results) = watcher
            .attach_registration(&root.join("abc480"), &b)
            .unwrap();
        let (mut restored, _inbox) = display(&b, generation, &results);
        wait_for(|| {
            restored.apply_execution_updates();
            (restored.current_problem().unwrap().run.phase == RunPhase::Finished).then_some(())
        });
        let case = &restored.current_problem().unwrap().run.cases[0];
        assert_eq!(case.verdict, CaseVerdict::WrongAnswer);
        assert_eq!(case.actual.as_deref().unwrap().trim(), "payload-abc480");
        assert_eq!(case.expected.as_deref().unwrap().trim(), "expected-abc480");
        assert_eq!(visible.contest_id(), "abc483");
        assert_eq!(visible.current_problem().unwrap().run.phase, RunPhase::Idle);
        assert!(inbox.try_recv().is_err());
        assert_eq!(watcher.status().accepted, 1);
        stop(worker, watcher);
    }

    /// Cross-Contest removals: deleting one source stops only that source's Stress attempt.
    #[test]
    fn removing_a_source_stops_only_its_own_stress_across_contests() {
        use crate::tui::app::StressPhase;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc483", true);
        let directory = root.join("abc483");
        let hold = directory.join("hold");
        let held = directory.join("held");
        // A case waits while `hold` exists and reports that it waits. Once a case waits, the
        // attempt can end only by cancellation, never by a later case missing its file.
        let marker = |path: &Path| path.to_string_lossy().replace('\\', "/");
        fs::write(
            directory.join("A.py"),
            format!(
                "import os, time\ndata = input()\nwhile os.path.exists({:?}):\n    open({:?}, 'w').close()\n    time.sleep(0.02)\nprint(data)\n",
                marker(&hold),
                marker(&held),
            ),
        )
        .unwrap();
        fs::write(directory.join("A.cpp"), "int main() {}\n").unwrap();
        fs::write(directory.join("A_gen.py"), "print(1)\n").unwrap();
        fs::write(directory.join("A_brute.py"), "print(input())\n").unwrap();
        let (worker, watcher) = start(root, python());
        let (generation, results) = watcher.attach_registration(&directory, &contest).unwrap();
        let (mut app, _inbox) = display(&contest, generation.clone(), &results);
        let stress = generation.request(
            "abc483_a",
            SourceName::primary_fixture("A", Language::Python),
            false,
            RunKind::Stress {
                base_seed: 1,
                count: None,
            },
        );
        worker
            .sender()
            .send(RunWorkerCommand::Run(stress.clone()))
            .unwrap();
        let passed = |app: &mut WatchApp| {
            app.apply_execution_updates();
            let state = &app.problems()[0].stress;
            (state.id == Some(stress.run_id) && state.phase == StressPhase::Running)
                .then_some(state.passed)
        };
        let before = wait_for(|| passed(&mut app).filter(|passed| *passed > 0));

        // A.cpp is removed: A.py's attempt keeps running and reporting.
        fs::remove_file(directory.join("A.cpp")).unwrap();
        thread::sleep(Duration::from_millis(600));
        wait_for(|| passed(&mut app).filter(|passed| *passed > before));

        // A.py is removed while one of its cases waits: its attempt is cancelled.
        fs::write(&hold, "").unwrap();
        wait_for(|| held.exists().then_some(()));
        fs::remove_file(directory.join("A.py")).unwrap();
        wait_for(|| {
            app.apply_execution_updates();
            (app.problems()[0].stress.phase != StressPhase::Running).then_some(())
        });
        assert_eq!(app.problems()[0].stress.phase, StressPhase::Cancelled);
        assert!(app.problems()[0].stress.failure.is_none());
        stop(worker, watcher);
    }

    #[test]
    fn source_removal_does_not_wait_for_cross_contest_save_admission() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let path = destination.join("A.py");
        fs::write(&path, "print(1)\n").unwrap();
        let mut index = synthetic_initialized_index(root);
        let (generation, results) = index.prepare_and_open(&destination, &contest).unwrap();
        let source = SourceName::primary_fixture("A", Language::Python);
        let old = generation.request("abc480_a", source.clone(), false, RunKind::Samples);
        let cpp = generation.request(
            "abc480_a",
            SourceName::primary_fixture("A", Language::Cpp),
            false,
            RunKind::Samples,
        );

        // Hold the save path at its normal ingress boundary, without timing the worker.
        index.immediate_remaining = 0;
        fs::write(&path, "print(2)\n").unwrap();
        notify_unsettled(&mut index, &path);
        assert_eq!(index.admissions.len(), 1);
        fs::remove_file(&path).unwrap();
        notify_unsettled(&mut index, &path);
        assert!(index.admissions.is_empty());
        assert_eq!(index.admission_bytes, 0);
        assert!(old.source_lifetime.is_retired());
        assert!(!cpp.source_lifetime.is_retired());

        fs::write(&path, "print(3)\n").unwrap();
        let new = generation.request("abc480_a", source, false, RunKind::Samples);
        let (mut app, _inbox) = display(&contest, generation, &results);
        results.admitted(&old, 1);
        assert!(!app.apply_execution_updates());
        results.admitted(&new, 1);
        assert!(app.apply_execution_updates());
        assert_eq!(app.problems()[0].run.id, Some(new.run_id));
    }

    #[test]
    fn missing_baseline_still_fences_issued_runs_for_that_source_and_epoch() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let path = destination.join("A.py");
        let watched_path = observed(&path);
        let mut index = synthetic_initialized_index(root);
        let (generation, results) = index.prepare_and_open(&destination, &contest).unwrap();
        let name = SourceName::primary_fixture("A", Language::Python);
        let (mut app, inbox) = display(&contest, generation.clone(), &results);

        assert!(index.sources[&watched_path].stamp.is_none());
        notify_unsettled(&mut index, &path);
        assert!(inbox.try_recv().is_err());
        assert!(index.admissions.is_empty());

        fs::write(&path, "print(1)\n").unwrap();
        let source = crate::tui::app::SourceState::new(path.clone(), name.clone()).unwrap();
        assert!(app.source_opened(0, source));
        let old = app.queue_run(0).unwrap();
        let other = generation.request(
            "abc480_a",
            SourceName::primary_fixture("A", Language::Cpp),
            false,
            RunKind::Samples,
        );
        fs::remove_file(&path).unwrap();
        // The first batch never saw the file present. Its UI request nevertheless exists.
        assert!(index.sources[&watched_path].stamp.is_none());
        notify_unsettled(&mut index, &path);
        notify_unsettled(&mut index, &path);
        assert!(old.source_lifetime.is_retired());
        assert!(!other.source_lifetime.is_retired());
        assert!(index.admissions.is_empty());
        assert!(matches!(
            inbox.try_recv().unwrap(),
            Message::ExecutionChanged
        ));
        assert!(matches!(
            inbox.try_recv().unwrap(),
            Message::WorkspaceSourceRemoved { .. }
        ));
        assert!(inbox.try_recv().is_err());
        results.admitted(&old, 1);
        assert!(app.apply_execution_updates());
        assert!(app.problems()[0].run.id.is_none());

        fs::write(&path, "print(2)\n").unwrap();
        let fresh = generation.request("abc480_a", name.clone(), false, RunKind::Samples);
        index.immediate_remaining = 0;
        // A callback can be late. The path now exists and the callback is a save candidate.
        notify_unsettled(&mut index, &path);
        assert!(!fresh.source_lifetime.is_retired());
        assert_eq!(index.admissions.len(), 1);
        results.admitted(&fresh, 1);
        assert!(app.apply_execution_updates());
        assert_eq!(app.problems()[0].run.id, Some(fresh.run_id));

        let old_epoch = index.sources[&watched_path].epoch;
        index.retire("abc480").unwrap();
        index.reconcile(None).unwrap();
        index.complete_initialization();
        let (renewed, _) = index.prepare_and_open(&destination, &contest).unwrap();
        let current = renewed.request("abc480_a", name, false, RunKind::Samples);
        assert_ne!(current.target.scope, fresh.target.scope);
        fs::remove_file(&path).unwrap();
        index
            .source_event(
                &watched_path,
                old_epoch,
                SourceEvent::Notification(Instant::now()),
                &mut HashMap::new(),
            )
            .unwrap();
        assert!(!current.source_lifetime.is_retired());
    }

    /// M2 boundary: the Cross-Contest index still knows primary sources only. Other
    /// sources are recognized there in M3; until then their saves are not admitted.
    #[test]
    fn cross_contest_watch_still_admits_primary_sources_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let contest = root.join("abc483");
        let (worker, watcher) = start(root, RunnerConfig::default());
        fs::write(contest.join("A.2.py"), "print(2)\n").unwrap();
        fs::write(contest.join("A.retry.py"), "print(3)\n").unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(watcher.status().accepted, 0);
        fs::write(contest.join("A.py"), "print(1)\n").unwrap();
        let accepted = wait_for(|| watcher.status().latest_save);
        assert_eq!(accepted.name.file_name(), "A.py");
        assert_eq!(watcher.status().accepted, 1);
        stop(worker, watcher);
    }

    #[test]
    fn actual_atomic_replacement_rename_and_recreation_filter_non_sources() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        let contest = root.join("abc483");
        let source = contest.join("A.py");
        let ignored = contest.join("A.cpp.tmp");
        fs::write(&source, "print(0)\n").unwrap();
        let (worker, watcher) = start(root, RunnerConfig::default());
        fs::write(&ignored, "ignored\n").unwrap();
        fs::write(contest.join(".gitignore"), "ignored\n").unwrap();
        fs::create_dir(contest.join("tests")).unwrap();
        fs::write(contest.join("tests/ignored.cpp"), "ignored\n").unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(watcher.status().accepted, 0);

        let temporary = contest.join("atomic.py.tmp");
        fs::write(&temporary, "print(1)\n").unwrap();
        fs::rename(&temporary, &source).unwrap();
        wait_for(|| (watcher.status().accepted == 1).then_some(()));
        fs::rename(&source, &temporary).unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(watcher.status().accepted, 1);
        fs::rename(&temporary, &source).unwrap();
        wait_for(|| (watcher.status().accepted == 2).then_some(()));
        fs::remove_file(&source).unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(watcher.status().accepted, 2);
        fs::write(&source, "print(2)\n").unwrap();
        wait_for(|| (watcher.status().accepted == 3).then_some(()));
        stop(worker, watcher);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_chmod_does_not_run_or_offer_hidden_view_but_writes_do() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        fixture(root, "abc483", false);
        let destination = root.join("abc480");
        let source = destination.join("A.py");
        let original = "print('expected-abc480')\n";
        fs::write(&source, original).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
        let (worker, watcher) = start(root, python());
        let (generation, results) = watcher.attach_registration(&destination, &contest).unwrap();
        let saves = watcher.saves();

        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
        thread::sleep(Duration::from_millis(450));
        watcher.reconcile(true).unwrap();
        assert_eq!(saves.accepted_sequence(), 0);
        assert!(saves.latest_after(0).0.is_none());
        let (app, _inbox) = display(&contest, generation, &results);
        assert_eq!(app.current_problem().unwrap().run.phase, RunPhase::Idle);
        drop(app);

        fs::write(&source, original).unwrap();
        let same_content = wait_for(|| saves.latest_after(0).0);
        assert_eq!(same_content.sequence, 1);
        assert_eq!(same_content.origin, SaveOrigin::Notification);

        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
        fs::write(&source, "print('new content')\n").unwrap();
        let mixed = wait_for(|| saves.latest_after(same_content.sequence).0);
        assert_eq!(mixed.sequence, 2);
        let (generation, results) = watcher.attach_registration(&destination, &contest).unwrap();
        let (mut app, _inbox) = display(&contest, generation, &results);
        wait_for(|| {
            app.apply_execution_updates();
            (app.current_problem().unwrap().run.phase == RunPhase::Finished).then_some(())
        });
        assert_eq!(
            app.current_problem().unwrap().run.cases[0]
                .actual
                .as_deref()
                .unwrap()
                .trim(),
            "new content"
        );
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
        thread::sleep(Duration::from_millis(450));
        assert_eq!(saves.accepted_sequence(), mixed.sequence);
        stop(worker, watcher);
    }

    #[test]
    fn discovers_new_and_moves_existing_contests_and_retires_deleted_scopes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", false);
        let a_path = root.join("abc483");
        let mapped = root.join("Group A");
        fs::create_dir(&mapped).unwrap();
        let (worker, watcher) = start(root, RunnerConfig::default());
        let (old, old_results) = watcher.attach_registration(&a_path, &a).unwrap();
        let b = fixture(root, "abc480", false);
        let b_path = root.join("abc480");
        wait_for(|| (watcher.status().indexed == 2).then_some(()));
        let (untouched, _) = watcher.attach_registration(&b_path, &b).unwrap();
        fs::rename(&a_path, mapped.join("abc483")).unwrap();
        config(root, "[[paths]]\npattern = '^abc483$'\npath = 'Group A'\n");
        wait_for(|| old_results.attach(mpsc::channel().0).err());
        wait_for(|| {
            (watcher.status().indexed == 2 && watcher.status().registered == 4).then_some(())
        });
        fs::write(mapped.join("abc483/A.py"), "print(3)\n").unwrap();
        let received = wait_for(|| watcher.status().latest_save);
        assert_ne!(received.target.scope, *old.scope());
        assert_eq!(received.target.scope.contest_id(), "abc483");
        let (still_current, _) = watcher.attach_registration(&b_path, &b).unwrap();
        assert_eq!(still_current.scope(), untouched.scope());
        fs::remove_dir_all(mapped.join("abc483")).unwrap();
        wait_for(|| (watcher.status().indexed == 1).then_some(()));
        stop(worker, watcher);
    }

    #[test]
    fn discovers_a_new_nested_mapping_through_existing_parent_notifications() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(
            root,
            "[[paths]]\npattern = '^abc483$'\npath = 'Group A/Inner B'\n",
        );
        let (worker, watcher) = start(root, RunnerConfig::default());
        assert_eq!(watcher.status().registered, 1);
        let mapped = root.join("Group A/Inner B");
        fs::create_dir_all(&mapped).unwrap();
        fixture(&mapped, "abc483", false);
        wait_for(|| {
            (watcher.status().indexed == 1 && watcher.status().registered == 4).then_some(())
        });
        fs::write(mapped.join("abc483/A.py"), "pass\n").unwrap();
        assert_eq!(
            wait_for(|| watcher.status().latest_save)
                .target
                .scope
                .contest_id(),
            "abc483"
        );
        stop(worker, watcher);
    }

    #[test]
    fn refresh_pause_blocks_old_generation_and_keeps_other_contest_live() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let mut a = fixture(root, "abc483", false);
        let b = fixture(root, "abc480", false);
        let active = root.join("abc483");
        let other = root.join("abc480");
        let (worker, watcher) = start(root, RunnerConfig::default());
        let (old, results) = watcher.attach_registration(&active, &a).unwrap();
        let (other_generation, _) = watcher.attach_registration(&other, &b).unwrap();
        watcher.pause("abc483").unwrap();
        assert!(results.attach(mpsc::channel().0).is_err());
        fs::write(active.join("A.py"), "print('during refresh')\n").unwrap();
        a.problems[0].title = "Rebuilt".into();
        workspace::save_metadata(&active, &a).unwrap();
        fs::write(other.join("A.py"), "print('other')\n").unwrap();
        let other_save = wait_for(|| watcher.status().latest_save);
        assert_eq!(other_save.target.scope, *other_generation.scope());

        watcher.resume("abc483").unwrap();
        let (new, _) = watcher.attach_registration(&active, &a).unwrap();
        assert_ne!(new.scope(), old.scope());
        thread::sleep(Duration::from_millis(350));
        assert_eq!(watcher.status().accepted, 1);
        fs::write(active.join("A.py"), "print('after refresh')\n").unwrap();
        let current = wait_for(|| {
            watcher
                .status()
                .latest_save
                .filter(|receipt| receipt.sequence == 2)
        });
        assert_eq!(current.target.scope, *new.scope());
        stop(worker, watcher);
    }

    #[test]
    fn reconciles_replaced_metadata_and_keeps_healthy_registrations_after_a_partial_error() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(
            root,
            "[[paths]]\npattern = '^arc100$'\npath = 'bad-parent'\n",
        );
        fs::write(root.join("bad-parent"), "can't watch a file as a directory").unwrap();
        let mut a = fixture(root, "abc483", false);
        let b = fixture(root, "abc480", false);
        let active = root.join("abc483");
        let other = root.join("abc480");
        let (worker, watcher) = start(root, RunnerConfig::default());
        assert!(watcher.status().warning.unwrap().contains("bad-parent"));
        let (old, results) = watcher.attach_registration(&active, &a).unwrap();
        let (warning_tx, warning_rx) = mpsc::channel();
        let view = results.attach(warning_tx).unwrap();
        assert!(matches!(
            warning_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Message::WorkspaceWatchWarning(Some(warning)) if warning.contains("bad-parent")
        ));
        drop(view);
        let (other_generation, _) = watcher.attach_registration(&other, &b).unwrap();
        a.problems[0].title = "Updated externally".into();
        workspace::save_metadata(&active, &a).unwrap();
        wait_for(|| results.attach(mpsc::channel().0).err());
        watcher.reconcile(true).unwrap();
        let (new, _) = watcher.attach_registration(&active, &a).unwrap();
        assert_ne!(old.scope(), new.scope());
        fs::write(other.join("A.py"), "print('healthy')\n").unwrap();
        let accepted = wait_for(|| watcher.status().latest_save);
        assert_eq!(accepted.target.scope, *other_generation.scope());
        stop(worker, watcher);
    }

    #[test]
    fn oversized_manifest_retires_only_its_generation_and_recovers_after_restoring() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", true);
        let b = fixture(root, "abc480", true);
        let active = root.join("abc483");
        let other = root.join("abc480");
        let manifest = active.join(".atc/contest.toml");
        let original = fs::read(&manifest).unwrap();
        let (worker, watcher) = start(root, python());
        let (old, old_results) = watcher.attach_registration(&active, &a).unwrap();
        let (other_generation, other_results) = watcher.attach_registration(&other, &b).unwrap();
        let (mut healthy, _inbox) = display(&b, other_generation.clone(), &other_results);

        let replacement = active.join(".atc/replacement.tmp");
        let file = fs::File::create(&replacement).unwrap();
        file.set_len(64 * 1024 * 1024).unwrap();
        drop(file);
        fs::rename(replacement, &manifest).unwrap();
        watcher.reconcile(false).unwrap();
        assert_eq!(watcher.status().indexed, 1);
        assert!(
            watcher
                .status()
                .warning
                .as_deref()
                .unwrap()
                .contains("abc483")
        );
        assert!(watcher.attach_registration(&active, &a).is_err());
        assert!(old_results.attach(mpsc::channel().0).is_err());

        fs::write(active.join("A.py"), "print('expected-abc483')\n").unwrap();
        fs::write(other.join("A.py"), "print('expected-abc480')\n").unwrap();
        let receipt = wait_for(|| watcher.status().latest_save);
        assert_eq!(receipt.target.scope, *other_generation.scope());
        wait_for(|| {
            healthy.apply_execution_updates();
            (healthy.current_problem().unwrap().run.phase == RunPhase::Finished).then_some(())
        });
        assert_eq!(
            healthy.current_problem().unwrap().run.cases[0].verdict,
            CaseVerdict::Accepted
        );
        assert_eq!(watcher.status().accepted, 1);

        fs::write(&manifest, original).unwrap();
        watcher.reconcile(false).unwrap();
        let (new, results) = watcher.attach_registration(&active, &a).unwrap();
        assert_ne!(old.scope(), new.scope());
        assert_eq!(watcher.status().indexed, 2);
        assert_eq!(
            watcher.attach_registration(&other, &b).unwrap().0.scope(),
            other_generation.scope()
        );
        let (mut restored, _inbox) = display(&a, new.clone(), &results);
        fs::write(
            active.join("A.py"),
            "print('expected-abc483')\n# restored\n",
        )
        .unwrap();
        let receipt = wait_for(|| {
            watcher
                .status()
                .latest_save
                .filter(|save| save.sequence == 2)
        });
        assert_eq!(receipt.target.scope, *new.scope());
        wait_for(|| {
            restored.apply_execution_updates();
            (restored.current_problem().unwrap().run.phase == RunPhase::Finished).then_some(())
        });
        assert_eq!(
            restored.current_problem().unwrap().run.cases[0].verdict,
            CaseVerdict::Accepted
        );
        stop(worker, watcher);
    }

    #[test]
    fn rescan_recovers_only_changed_sources_when_notifications_were_lost() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        fs::write(root.join("abc483/A.py"), "pass\n").unwrap();
        let (worker, watcher) = start(root, RunnerConfig::default());
        watcher.request(Command::DropNotifications).unwrap();
        fs::write(root.join("abc480/A.py"), "print(0)\n").unwrap();
        fs::write(root.join("abc480/A.py"), "print(1)\n").unwrap();
        thread::sleep(Duration::from_millis(350));
        assert_eq!(watcher.status().accepted, 0);
        watcher.reconcile(true).unwrap();
        let recovered = wait_for(|| watcher.status().latest_save);
        assert_eq!(recovered.target.scope.contest_id(), "abc480");
        assert_eq!(recovered.sequence, 1);
        assert_eq!(recovered.origin, SaveOrigin::Reconciliation);
        assert!(watcher.saves().latest_after(0).0.is_none());
        stop(worker, watcher);
    }

    #[test]
    fn recovery_deduplicates_a_late_notification_but_keeps_a_same_content_resave() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", false);
        let destination = watcher::watch_directory(&root.join("abc480")).unwrap();
        let path = destination.join("A.py");
        fs::write(&path, "print(0)\n").unwrap();
        let (worker, watcher) = start(root, RunnerConfig::default());
        watcher.request(Command::DropNotifications).unwrap();
        #[cfg(target_os = "macos")]
        {
            watcher.isolate_from_backend().unwrap();
            watcher.source_batch_for_test(vec![path.clone()]).unwrap();
            assert_eq!(watcher.status().accepted, 0);
        }
        fs::write(&path, "print(1)\n").unwrap();
        watcher.reconcile(true).unwrap();
        assert_eq!(
            wait_for(|| watcher.status().latest_save).origin,
            SaveOrigin::Reconciliation
        );
        watcher.source_batch_for_test(vec![path.clone()]).unwrap();
        assert_eq!(watcher.status().accepted, 1);
        assert!(watcher.saves().latest_after(0).0.is_none());

        let before = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "print(1)\n").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(before + Duration::from_secs(2))
            .unwrap();
        assert_ne!(before, fs::metadata(&path).unwrap().modified().unwrap());
        watcher.source_batch_for_test(vec![path]).unwrap();
        assert_eq!(watcher.status().accepted, 2);
        assert_eq!(
            watcher.saves().latest_after(0).0.unwrap().origin,
            SaveOrigin::Notification
        );
        stop(worker, watcher);
    }

    #[test]
    fn a_batch_publishes_only_its_latest_save_and_rescan_does_not_replace_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        fixture(root, "abc478", false);
        let (worker, watcher) = start(root, RunnerConfig::default());
        watcher.request(Command::DropNotifications).unwrap();
        let first = root.join("abc483/A.py");
        let last = root.join("abc480/A.cpp");
        fs::write(&first, "pass\n").unwrap();
        fs::write(&last, "int main() {}\n").unwrap();
        let observed = |path: &Path| {
            watcher::watch_directory(path.parent().unwrap())
                .unwrap()
                .join(path.file_name().unwrap())
        };
        watcher
            .source_batch_for_test(vec![observed(&first), observed(&last)])
            .unwrap();
        assert_eq!(watcher.status().accepted, 2);
        let saves = watcher.saves();
        let displayed = saves.latest_after(0).0.unwrap();
        assert_eq!(displayed.sequence, 2);
        assert_eq!(displayed.target.scope.contest_id(), "abc480");
        assert_eq!(displayed.name.language(), Language::Cpp);
        assert_eq!(displayed.path, last);
        assert!(!saves.is_current(1));

        fs::write(root.join("abc478/A.py"), "pass\n").unwrap();
        thread::sleep(Duration::from_millis(350));
        watcher.reconcile(true).unwrap();
        assert_eq!(
            wait_for(|| watcher
                .status()
                .latest_save
                .filter(|receipt| receipt.sequence == 3))
            .origin,
            SaveOrigin::Reconciliation
        );
        assert_eq!(saves.accepted_sequence(), 3);
        assert_eq!(
            saves.latest_after(0).0.unwrap().sequence,
            displayed.sequence
        );
        assert!(saves.latest_after(displayed.sequence).0.is_none());
        stop(worker, watcher);
    }

    #[test]
    fn native_saves_preempt_and_requeue_the_original_sample_run_then_join_on_stop() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", true);
        let b = fixture(root, "abc480", true);
        let mut runner = python();
        runner.timeout_seconds = 10.0;
        let (worker, watcher) = start(root, runner);
        let (a_generation, a_results) = watcher
            .attach_registration(&root.join("abc483"), &a)
            .unwrap();
        let (b_generation, b_results) = watcher
            .attach_registration(&root.join("abc480"), &b)
            .unwrap();
        let (mut a_display, _a_messages) = display(&a, a_generation, &a_results);
        let (mut b_display, _b_messages) = display(&b, b_generation, &b_results);
        fs::write(
            root.join("abc483/A.py"),
            "import time\ntime.sleep(2)\nprint(input())\n",
        )
        .unwrap();
        let first = wait_for(|| {
            a_display.apply_execution_updates();
            let run = &a_display.current_problem().unwrap().run;
            (run.phase == RunPhase::Running).then_some(run.id).flatten()
        });
        fs::write(
            root.join("abc480/A.py"),
            "import time\ntime.sleep(8)\nprint(input())\n",
        )
        .unwrap();
        wait_for(|| {
            a_display.apply_execution_updates();
            b_display.apply_execution_updates();
            let a_run = &a_display.current_problem().unwrap().run;
            let b_run = &b_display.current_problem().unwrap().run;
            (a_run.phase == RunPhase::Queued
                && a_run.id == Some(first)
                && b_run.phase == RunPhase::Running)
                .then_some(())
        });
        let receipts = watcher.saves();
        let latest = wait_for(|| receipts.latest_after(0).0.filter(|save| save.sequence == 2));
        assert_eq!(latest.target.scope.contest_id(), "abc480");
        assert_eq!(latest.sequence, 2);
        assert!(
            receipts.latest_after(latest.sequence).0.is_none(),
            "the requeue creates no display candidate"
        );
        let stopped_at = Instant::now();
        stop(worker, watcher);
        assert!(stopped_at.elapsed() < Duration::from_secs(5));
        assert!(a_results.attach(mpsc::channel().0).is_err());
        assert!(b_results.attach(mpsc::channel().0).is_err());
        fs::remove_dir_all(root.join("abc480")).unwrap();
    }

    // Workspace Home (P3): the watcher keeps its registrations, index and baselines, and
    // suspends admission. Saves made in Home become baselines and never run.

    fn suspend(index: &mut WatchIndex) {
        index.suspend().unwrap();
    }

    fn reopen(index: &mut WatchIndex, root: &Path, contest: &Contest) -> Attached {
        index
            .attach(&root.join(&contest.contest_id), contest)
            .unwrap()
    }

    /// Writes `content` with a distinct modification time, so that a same-content save is
    /// a new write regardless of the timestamp resolution.
    fn save_at(path: &Path, content: &str, seconds: u64) {
        fs::write(path, content).unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(
                std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds),
            )
            .unwrap();
    }

    fn scope_of(index: &WatchIndex, id: &str) -> crate::tui::message::RunScope {
        index.contests[id].context.generation.scope().clone()
    }

    #[test]
    fn home_ends_the_execution_session_and_keeps_the_index_and_baselines() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let source = root.join("abc483/A.py");
        save_at(&source, "print(0)\n", 1);
        let mut index = stepped_index(root);
        let before = scope_of(&index, "abc483");
        let (_, old_results) = index.prepare_and_open(&root.join("abc483"), &a).unwrap();
        save_at(&source, "print(1)\n", 2);
        notify(&mut index, &source);
        assert_eq!(accepted(&index), 1);
        let registered = index.installed.len();
        let stamps: Vec<_> = index
            .sources
            .values()
            .map(|s| format!("{:?}", s.stamp.as_ref().map(|s| &s.fingerprint)))
            .collect();

        suspend(&mut index);
        let saves = SaveReceipts(index.status.clone());
        assert!(
            saves.latest_after(0).0.is_none(),
            "no earlier save is a candidate"
        );
        assert!(index.status.lock().unwrap().latest_save.is_none());
        assert!(
            !old_results.is_registered(),
            "the session's results are discarded"
        );
        let renewed = scope_of(&index, "abc483");
        assert_ne!(renewed, before);
        assert!(index.sources.values().all(|source| {
            &source.target.scope
                == index.contests[source.target.scope.contest_id()]
                    .context
                    .generation
                    .scope()
        }));
        assert_eq!(index.installed.len(), registered, "registrations are kept");
        assert_eq!(
            index
                .sources
                .values()
                .map(|s| format!("{:?}", s.stamp.as_ref().map(|s| &s.fingerprint)))
                .collect::<Vec<_>>(),
            stamps,
            "baselines are kept"
        );
        assert!(
            index
                .contests
                .values()
                .all(|contest| !contest.samples_verified())
        );

        let attached = reopen(&mut index, root, &a);
        assert_eq!(attached.resumed_through, Some(1));
        assert_eq!(attached.registration.0.scope(), &renewed);
        assert!(attached.registration.1.is_registered());
        // An open that is not a reopen resumes nothing.
        assert_eq!(reopen(&mut index, root, &a).resumed_through, None);
    }

    #[test]
    fn home_saves_are_absorbed_and_only_saves_after_reopen_run() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let notified = root.join("abc483/A.py");
        let lost = root.join("abc480/A.py");
        save_at(&notified, "print(0)\n", 1);
        save_at(&lost, "print(0)\n", 1);
        let mut index = stepped_index(root);
        suspend(&mut index);

        // A notified save, a save whose notification is lost and an atomic save in Home.
        save_at(&notified, "print('home')\n", 2);
        notify(&mut index, &notified);
        save_at(&lost, "print('home')\n", 2);
        periodic_pass(&mut index);
        let temporary = notified.with_file_name("A.py.tmp");
        save_at(&temporary, "print('atomic')\n", 3);
        fs::rename(&temporary, &notified).unwrap();
        notify(&mut index, &notified);
        assert_eq!(accepted(&index), 0, "nothing in Home runs");

        let attached = reopen(&mut index, root, &a);
        assert_eq!(attached.resumed_through, Some(0));
        periodic_pass(&mut index);
        // A late callback for the absorbed write is a duplicate.
        notify(&mut index, &notified);
        assert_eq!(accepted(&index), 0, "Home saves do not run after reopen");

        // The same bytes as the absorbed write, saved again after reopen, are a new save.
        save_at(&notified, "print('atomic')\n", 4);
        notify(&mut index, &notified);
        assert_eq!(accepted(&index), 1);
        let save = latest(&index);
        assert_eq!(save.origin, SaveOrigin::Notification);
        assert_eq!(&save.target.scope, &scope_of(&index, "abc483"));
        let saves = SaveReceipts(index.status.clone());
        assert_eq!(
            saves
                .latest_after(attached.resumed_through.unwrap())
                .0
                .map(|save| save.sequence),
            Some(1)
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_lost_home_notification_before_any_home_pass_is_recovered_without_a_view_candidate() {
        // Not guaranteed: neither the notification nor a pass in Home observed the write,
        // so the first pass after reopen recovers it. Recovery never switches the view.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", false);
        let source = root.join("abc483/A.py");
        save_at(&source, "print(0)\n", 1);
        let mut index = stepped_index(root);
        suspend(&mut index);
        save_at(&source, "print('home')\n", 2);
        lose_directory_notifications(&index.file_watcher, &root.join("abc483"));
        let attached = reopen(&mut index, root, &a);
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 1);
        assert_eq!(latest(&index).origin, SaveOrigin::Reconciliation);
        let saves = SaveReceipts(index.status.clone());
        assert!(
            saves
                .latest_after(attached.resumed_through.unwrap())
                .0
                .is_none()
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn native_callbacks_received_before_reopen_are_absorbed_whatever_their_window() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", false);
        fixture(root, "abc480", false);
        let before_home = root.join("abc483/A.py");
        let in_home = root.join("abc480/A.py");
        save_at(&before_home, "print(0)\n", 1);
        save_at(&in_home, "print(0)\n", 1);
        let mut index = stepped_index(root);
        // `stepped_index` cleared the inbox with its interests.
        index.reconcile(None).unwrap();
        index.complete_initialization();
        drain_directory(&mut index, &root.join("abc480"));
        let accepted_before = accepted(&index);

        // Saved just before Home: the callback is still in its fixed window at suspension.
        save_at(&before_home, "print('before home')\n", 2);
        index
            .file_watcher
            .wait_received_for_test(&observed(&before_home));
        suspend(&mut index);
        admit_received(&mut index, &[]);
        // Saved in Home: its callback has arrived but its window has not ended at reopen.
        save_at(&in_home, "print('in home')\n", 2);
        index
            .file_watcher
            .wait_received_for_test(&observed(&in_home));
        let attached = reopen(&mut index, root, &a);
        assert!(
            index.file_watcher.take_received().is_none(),
            "reopen took the inbox"
        );
        assert_eq!(accepted(&index), accepted_before);

        save_at(&in_home, "print('after reopen')\n", 3);
        admit_received(&mut index, &[&in_home]);
        assert_eq!(accepted(&index), accepted_before + 1);
        assert_eq!(latest(&index).target.scope.contest_id(), "abc480");
        assert!(latest(&index).sequence > attached.resumed_through.unwrap());
    }

    #[test]
    fn home_topology_changes_are_reconciled_and_reopen_rejects_retired_contests() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", false);
        let b = fixture(root, "abc480", false);
        let mut index = stepped_index(root);
        suspend(&mut index);
        fs::remove_dir_all(root.join("abc480")).unwrap();
        let c = fixture(root, "abc478", false);
        topology_notification(&mut index);
        assert!(!index.contests.contains_key("abc480"));
        assert!(index.contests.contains_key("abc478"));
        // A contest discovered in Home is registered for the next session, still absorbed.
        fs::write(root.join("abc478/A.py"), "print(1)\n").unwrap();
        notify(&mut index, &root.join("abc478/A.py"));
        assert_eq!(accepted(&index), 0);
        let error = match index.attach(&root.join("abc480"), &b) {
            Err(error) => error,
            Ok(_) => panic!("a deleted contest cannot be reopened"),
        };
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(index.suspended, "a failed open keeps Home suspended");
        reopen(&mut index, root, &c);
        reopen(&mut index, root, &a);
        assert!(!index.suspended);
    }

    #[test]
    fn suspend_cancels_the_running_attempt_and_discards_queued_work_and_results() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", true);
        let b = fixture(root, "abc480", true);
        let mut runner = python();
        runner.timeout_seconds = 30.0;
        let (worker, watcher) = start(root, runner);
        let (a_generation, a_results) = watcher
            .attach_registration(&root.join("abc483"), &a)
            .unwrap();
        let (b_generation, b_results) = watcher
            .attach_registration(&root.join("abc480"), &b)
            .unwrap();
        let (mut a_display, _a_messages) = display(&a, a_generation, &a_results);
        let (mut b_display, _b_messages) = display(&b, b_generation, &b_results);
        fs::write(root.join("abc483/A.py"), "import time\ntime.sleep(20)\n").unwrap();
        wait_for(|| {
            a_display.apply_execution_updates();
            (a_display.current_problem().unwrap().run.phase == RunPhase::Running).then_some(())
        });
        fs::write(root.join("abc480/A.py"), "import time\ntime.sleep(20)\n").unwrap();
        wait_for(|| {
            a_display.apply_execution_updates();
            b_display.apply_execution_updates();
            (a_display.current_problem().unwrap().run.phase == RunPhase::Queued
                && b_display.current_problem().unwrap().run.phase == RunPhase::Running)
                .then_some(())
        });

        let suspended_at = Instant::now();
        watcher.suspend().unwrap();
        // The attempts sleep for 20 seconds: returning earlier means the running one was
        // cancelled and joined, and the queued one never starts.
        assert!(suspended_at.elapsed() < Duration::from_secs(10));
        assert!(!a_results.is_registered() && !b_results.is_registered());
        assert!(watcher.saves().latest_after(0).0.is_none());

        let attached = watcher.attach_view(&root.join("abc483"), &a).unwrap();
        let through = attached.resumed_through.unwrap();
        assert!(through >= 2);
        let (generation, results) = attached.registration;
        let (mut reopened, _messages) = display(&a, generation, &results);
        reopened.apply_execution_updates();
        assert_eq!(
            reopened.current_problem().unwrap().run.phase,
            RunPhase::Idle
        );

        fs::write(root.join("abc483/A.py"), "print(input())\n").unwrap();
        wait_for(|| {
            reopened.apply_execution_updates();
            (reopened.current_problem().unwrap().run.phase == RunPhase::Finished).then_some(())
        });
        assert_eq!(
            reopened.current_problem().unwrap().run.cases[0].verdict,
            CaseVerdict::Accepted
        );
        let save = watcher.saves().latest_after(through).0.unwrap();
        assert_eq!(save.sequence, through + 1);
        stop(worker, watcher);
    }

    /// Windows: a directory with an open handle below it cannot be renamed. The handles of
    /// a stopped watcher are closed before `stop` returns, so the rename succeeds at once.
    #[cfg(windows)]
    #[test]
    fn stop_closes_every_directory_handle_before_returning() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(
            root,
            "[[paths]]\npattern = '^abc483$'\npath = 'Group A/Inner B'\n",
        );
        let mapped = root.join("Group A/Inner B");
        fs::create_dir_all(&mapped).unwrap();
        let a = fixture(&mapped, "abc483", false);
        for _ in 0..5 {
            let (worker, watcher) = start(root, RunnerConfig::default());
            assert_eq!(watcher.status().registered, 4);
            watcher
                .attach_registration(&mapped.join("abc483"), &a)
                .unwrap();
            watcher.suspend().unwrap();
            stop(worker, watcher);
            fs::rename(root.join("Group A"), root.join("Group A moved")).unwrap();
            fs::rename(root.join("Group A moved"), root.join("Group A")).unwrap();
        }
    }

    /// Windows: the handles kept in Home are on the Workspace root, the route parents and
    /// each contest directory, not below them. Moving, deleting and replacing contest data
    /// in Home succeeds, and the watcher follows the change.
    #[cfg(windows)]
    #[test]
    fn home_keeps_handles_that_allow_moving_deleting_and_replacing_contest_data() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let a = fixture(root, "abc483", true);
        fixture(root, "abc480", true);
        let c = fixture(root, "abc478", true);
        let (worker, watcher) = start(root, RunnerConfig::default());
        watcher.attach_view(&root.join("abc483"), &a).unwrap();
        watcher.suspend().unwrap();

        // Move a contest out of the Workspace and back, delete another, and replace the
        // tests directory and the manifest of a third, as Refresh and Migrate do.
        let outside = tempfile::tempdir().unwrap();
        fs::rename(root.join("abc483"), outside.path().join("abc483")).unwrap();
        fs::remove_dir_all(root.join("abc480")).unwrap();
        let staged = root.join("abc478/.tests-staged");
        fs::create_dir(&staged).unwrap();
        fs::rename(root.join("abc478/tests"), root.join("abc478/.tests-old")).unwrap();
        fs::rename(&staged, root.join("abc478/tests")).unwrap();
        fs::remove_dir_all(root.join("abc478/.tests-old")).unwrap();
        let manifest = root.join("abc478/.atc/contest.toml");
        let replacement = root.join("abc478/.atc/contest.toml.new");
        fs::copy(&manifest, &replacement).unwrap();
        fs::rename(&replacement, &manifest).unwrap();
        wait_for(|| (watcher.status().indexed == 1).then_some(()));
        fs::rename(outside.path().join("abc483"), root.join("abc483")).unwrap();
        wait_for(|| (watcher.status().indexed == 2).then_some(()));

        // The replaced tests directory is checked again on the next use.
        let error = match watcher.attach_view(&root.join("abc478"), &c) {
            Err(error) => error,
            Ok(_) => panic!("an empty tests directory requires repair"),
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        watcher.attach_view(&root.join("abc483"), &a).unwrap();
        stop(worker, watcher);
    }

    // P4A: contests are indexed in the background, the opened one first.

    /// `initialize` only, as `WorkspaceWatcher::start` returns: discovery and the directory
    /// registrations, no contest indexed. Native delivery stays on.
    fn initialized_index(root: &Path) -> WatchIndex {
        let mut index = uninitialized_index(root);
        index.initialize().unwrap();
        index
    }

    /// `initialized_index` for tests that check state transitions with synthetic
    /// notifications only and call `prepare_and_open` directly. On macOS the recursive root
    /// stream can deliver the callbacks of the test's own directory setup and removal late,
    /// also after a registration update restarts the stream. A topology callback during the
    /// sample check of an open rightly rejects it (`Interrupted`), and only the production
    /// `attach` reconciles and retries, so native callbacks are ignored from the start.
    /// Registrations, baselines and checks still use the real backend.
    fn synthetic_initialized_index(root: &Path) -> WatchIndex {
        let mut index = uninitialized_index(root);
        #[cfg(target_os = "macos")]
        index.file_watcher.isolate_callbacks_for_test();
        index.initialize().unwrap();
        index
    }

    fn uninitialized_index(root: &Path) -> WatchIndex {
        WatchIndex::new(
            std::path::absolute(root).unwrap(),
            workspace::contest_directory_identity(root).unwrap(),
            RunnerConfig::default(),
            Arc::new(RunWorker::start_workspace().unwrap()),
            WorkspaceFileWatcher::new().unwrap(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(WatchStatus::default())),
        )
    }

    fn progress(index: &WatchIndex) -> Option<(usize, usize)> {
        SaveReceipts(index.status.clone()).initialization()
    }

    fn contests(root: &Path, ids: impl IntoIterator<Item = String>) -> Vec<Contest> {
        ids.into_iter()
            .map(|id| {
                let contest = fixture(root, &id, false);
                fs::write(root.join(&id).join("A.py"), "print(0)\n").unwrap();
                contest
            })
            .collect()
    }

    /// A contest with `problems` problems and a Python source for each, like the 90 and
    /// 150 problem contests of the performance study.
    fn large_fixture(root: &Path, id: &str, problems: usize) -> Contest {
        let contest = Contest {
            contest_id: id.into(),
            problems: (1..=problems)
                .map(|number| Problem {
                    index: format!("{number:03}"),
                    title: format!("Problem {number}"),
                    task_id: format!("{id}_{number}"),
                    url: format!("https://atcoder.jp/contests/{id}/tasks/{id}_{number}"),
                    sample_count: 0,
                })
                .collect(),
        };
        let directory = root.join(id);
        workspace::save_metadata(&directory, &contest).unwrap();
        for problem in &contest.problems {
            fs::write(
                directory.join(format!("{}.py", problem.index)),
                "print(0)\n",
            )
            .unwrap();
        }
        contest
    }

    fn baselined(index: &WatchIndex, id: &str) -> bool {
        index
            .sources
            .values()
            .filter(|source| source.target.scope.contest_id() == id)
            .all(|source| !source.baseline_pending)
    }

    #[test]
    fn the_opened_contest_is_indexed_and_baselined_before_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let all = contests(root, (900..906).map(|n| format!("abc{n}")));
        let mut index = synthetic_initialized_index(root);
        assert!(
            index.contests.is_empty(),
            "Ready does not wait for indexing"
        );
        assert_eq!(index.pending.len(), 6);
        assert_eq!(progress(&index), Some((0, 6)));
        #[cfg(not(target_os = "macos"))]
        for contest in &all {
            let directory = watcher::watch_directory(&root.join(&contest.contest_id)).unwrap();
            assert!(
                index.installed.contains_key(&directory),
                "every contest directory is registered before Ready"
            );
        }

        let target = &all[3];
        let destination = root.join(&target.contest_id);
        let (generation, _) = index.prepare_and_open(&destination, target).unwrap();
        assert_eq!(generation.scope().contest_id(), "abc903");
        assert_eq!(
            index.contests.len(),
            1,
            "only the opened contest is indexed"
        );
        assert!(baselined(&index, "abc903"));
        let python = &index.sources[&observed(&destination.join("A.py"))];
        assert!(python.stamp.is_some());
        assert_eq!(progress(&index), Some((1, 6)));
        assert_eq!(accepted(&index), 0);

        index.complete_initialization();
        assert_eq!(index.contests.len(), 6);
        assert!(
            all.iter()
                .all(|contest| baselined(&index, &contest.contest_id))
        );
        assert_eq!(
            progress(&index),
            None,
            "the status line clears when every contest is ready"
        );
        assert_eq!(index.status.lock().unwrap().indexed, 6);
        assert_eq!(accepted(&index), 0, "indexing runs nothing");
        assert_eq!(
            index
                .prepare_and_open(&destination, target)
                .unwrap()
                .0
                .scope(),
            generation.scope(),
            "the background keeps the opened generation"
        );
    }

    #[test]
    fn opening_a_partly_baselined_contest_takes_its_remaining_baselines_first() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let large = large_fixture(root, "abc900", 90);
        let small = contests(root, ["abc901".to_owned()]).remove(0);
        let mut index = synthetic_initialized_index(root);
        index.index_pending("abc900");
        let pending_baselines = index.unstamped.len();
        assert_eq!(pending_baselines, 180);
        // A few background baselines, then a switch to the other contest.
        for _ in 0..3 {
            let path = index.unstamped.pop_front().unwrap();
            index.take_baseline(&path);
        }
        index
            .prepare_and_open(&root.join("abc901"), &small)
            .unwrap();
        assert!(baselined(&index, "abc901"));
        assert_eq!(
            index.unstamped.len(),
            pending_baselines - 3,
            "the large contest waits"
        );
        // A switch back to the large contest completes it before attaching.
        index
            .prepare_and_open(&root.join("abc900"), &large)
            .unwrap();
        assert!(baselined(&index, "abc900"));
        assert!(index.unstamped.is_empty());
        assert_eq!(accepted(&index), 0);
    }

    /// A large contest is indexed as a whole, then its baselines are read in slices, so the
    /// turns that read them still admit saves of a ready contest.
    #[test]
    fn a_large_contest_does_not_hold_admission_while_its_baselines_are_read() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let small = contests(root, ["abc100".to_owned()]).remove(0);
        large_fixture(root, "abc900", 150);
        let mut index = synthetic_initialized_index(root);
        let destination = root.join("abc100");
        index.prepare_and_open(&destination, &small).unwrap();
        // Only the recorded callbacks below are admitted.
        index.file_watcher.drop_notifications();
        let ordinary = observed(&destination.join("A.py"));
        let epoch = index.sources[&ordinary].epoch;
        let mut turns = 0;
        while index.has_init_work() {
            turns += 1;
            fs::write(&ordinary, format!("print({turns})\n")).unwrap();
            index.file_watcher.record_source_for_test(
                &ordinary,
                epoch,
                Instant::now() - Duration::from_secs(1),
            );
            step(&mut index, None);
            assert_eq!(
                accepted(&index),
                turns,
                "turn {turn} admitted its save",
                turn = turns
            );
            assert!(turns < 1000, "initialization did not finish");
        }
        assert!(
            turns > 2,
            "indexing and 300 baselines span several turns, not one ({turns})"
        );
        assert!(baselined(&index, "abc900"));
        let latest = index.status.lock().unwrap().latest_save.clone().unwrap();
        assert_eq!(latest.target.scope.contest_id(), "abc100");
    }

    /// Windows and Linux register every contest directory before Ready. A save to a contest
    /// that is not indexed yet is held and runs as a notification in its arrival order, so
    /// the latest save is still the view candidate.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn saves_to_a_contest_not_indexed_yet_run_in_arrival_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let all = contests(root, (900..906).map(|n| format!("abc{n}")));
        let mut index = initialized_index(root);
        let opened = root.join("abc900");
        index.prepare_and_open(&opened, &all[0]).unwrap();
        let unindexed = root.join("abc904/A.py");
        fs::write(&unindexed, "print('first')\n").unwrap();
        index
            .file_watcher
            .wait_received_for_test(&observed(&unindexed));
        assert!(index.pending.contains_key("abc904"), "held, not indexed");
        let ready = opened.join("A.py");
        fs::write(&ready, "print('second')\n").unwrap();
        index.file_watcher.wait_received_for_test(&observed(&ready));

        let saves = SaveReceipts(index.status.clone());
        let deadline = Instant::now() + Duration::from_secs(8);
        while accepted(&index) < 2 {
            assert!(Instant::now() < deadline, "{}", saves.describe_for_test());
            step(&mut index, None);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(accepted(&index), 2);
        let candidate = saves.latest_after(0).0.unwrap();
        assert_eq!(candidate.target.scope.contest_id(), "abc900");
        assert_eq!(candidate.sequence, 2, "the later save stays the latest");
        assert_eq!(candidate.origin, SaveOrigin::Notification);
        // The held save ran once. Its baseline is the write it ran.
        index.complete_initialization();
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 2);
    }

    /// A contest indexed in the background, between registration and baseline: a notified
    /// write runs once, and a pass never reads a source before its baseline.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_save_while_a_contest_is_baselined_runs_once_and_passes_wait_for_the_baseline() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        contests(root, ["abc900".to_owned(), "abc901".to_owned()]);
        let mut index = initialized_index(root);
        index.index_pending("abc901");
        assert!(!baselined(&index, "abc901"));
        let path = root.join("abc901/A.py");
        fs::write(&path, "print(1)\n").unwrap();
        index.file_watcher.wait_received_for_test(&observed(&path));
        periodic_pass(&mut index);
        assert_eq!(
            accepted(&index),
            0,
            "a pass does not read a source before its baseline"
        );
        admit_received(&mut index, &[&path]);
        assert_eq!(accepted(&index), 1);
        assert_eq!(latest(&index).origin, SaveOrigin::Notification);
        index.complete_initialization();
        periodic_pass(&mut index);
        assert_eq!(
            accepted(&index),
            1,
            "its baseline is not read again over the save"
        );
        fs::write(&path, "print(2)\n").unwrap();
        admit_received(&mut index, &[&path]);
        assert_eq!(accepted(&index), 2);
    }

    /// The unchanged boundary: a write before the baseline whose notification is lost is the
    /// start state. In the background this can happen after Ready for the contests that are
    /// not indexed yet.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_lost_notification_before_a_background_baseline_leaves_the_write_as_the_start_state() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        contests(root, ["abc900".to_owned(), "abc901".to_owned()]);
        let mut index = initialized_index(root);
        let path = root.join("abc901/A.py");
        fs::write(&path, "print(1)\n").unwrap();
        lose_directory_notifications(&index.file_watcher, &root.join("abc901"));
        index.complete_initialization();
        drain_directory(&mut index, &root.join("abc900"));
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 0);
        fs::write(&path, "print(2)\n").unwrap();
        admit_received(&mut index, &[&path]);
        assert_eq!(accepted(&index), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_contest_that_fails_to_index_is_reported_and_its_held_saves_are_discarded() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        contests(root, ["abc900".to_owned(), "abc901".to_owned()]);
        let mut index = initialized_index(root);
        // Changed after discovery: the contest no longer owns its directory.
        let mut other = fixture(root, "abc901", false);
        other.contest_id = "abc999".into();
        other.problems[0].task_id = "abc999_a".into();
        other.problems[0].url = "https://atcoder.jp/contests/abc999/tasks/abc999_a".into();
        workspace::save_metadata(&root.join("abc901"), &other).unwrap();
        let path = root.join("abc901/A.py");
        fs::write(&path, "print(1)\n").unwrap();
        index.file_watcher.wait_received_for_test(&observed(&path));
        step(&mut index, None);
        assert!(!index.contests.contains_key("abc901"));
        assert!(index.file_watcher.notified_pending().is_empty());
        index.complete_initialization();
        assert_eq!(
            progress(&index),
            None,
            "a failed contest does not hold initialization"
        );
        assert_eq!(index.contests.len(), 1);
        drain_directory(&mut index, &root.join("abc901"));
        assert_eq!(accepted(&index), 0);
    }

    #[test]
    fn retired_and_paused_contests_leave_the_queue_and_resume_reindexes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let all = contests(root, (900..904).map(|n| format!("abc{n}")));
        let mut index = synthetic_initialized_index(root);
        index
            .prepare_and_open(&root.join("abc900"), &all[0])
            .unwrap();
        // Deleted before it was indexed: a reconciliation drops it from the queue.
        fs::remove_dir_all(root.join("abc901")).unwrap();
        index.reconcile(None).unwrap();
        assert!(!index.pending.contains_key("abc901"));
        // Refresh of a contest that is not indexed yet.
        let (reply, result) = mpsc::channel();
        index.handle(Command::Pause {
            id: "abc902".into(),
            reply,
        });
        result.try_recv().unwrap().unwrap();
        assert!(!index.pending.contains_key("abc902"));
        #[cfg(not(target_os = "macos"))]
        assert!(
            !index
                .installed
                .contains_key(&watcher::watch_directory(&root.join("abc902")).unwrap())
        );
        let (reply, result) = mpsc::channel();
        index.handle(Command::Resume {
            id: "abc902".into(),
            reply,
        });
        result.try_recv().unwrap().unwrap();
        index
            .prepare_and_open(&root.join("abc902"), &all[2])
            .unwrap();
        assert!(baselined(&index, "abc902"));
        index.complete_initialization();
        let mut indexed: Vec<_> = index.contests.keys().cloned().collect();
        indexed.sort();
        assert_eq!(indexed, ["abc900", "abc902", "abc903"]);
    }

    /// Waits until every callback for earlier changes in `directory` has been received. One
    /// write can be reported more than once, and a duplicate that arrives while a save is
    /// absorbed rightly counts as a possible newer write.
    #[cfg(not(target_os = "macos"))]
    fn wait_directory_received(index: &WatchIndex, directory: &Path) {
        let probe = directory.join(watcher::PROBE_NAME_FOR_TEST);
        index.file_watcher.set_probe_for_test(observed(&probe));
        fs::write(&probe, "probe").unwrap();
        index.file_watcher.wait_probe_for_test();
    }

    /// Workspace Home during initialization: the background continues and absorbs saves.
    /// A reopen of a contest that is still waiting absorbs its held callbacks first.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn home_during_initialization_absorbs_saves_of_contests_indexed_later() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let all = contests(root, (900..906).map(|n| format!("abc{n}")));
        let mut index = initialized_index(root);
        index
            .prepare_and_open(&root.join("abc900"), &all[0])
            .unwrap();
        suspend(&mut index);
        let later = root.join("abc902/A.py");
        let reopened = root.join("abc904/A.py");
        save_at(&later, "print('home')\n", 2);
        index.file_watcher.wait_received_for_test(&observed(&later));
        wait_directory_received(&index, &root.join("abc902"));
        // One background slice indexes the contest with a held callback; its batch absorbs.
        // A slice always indexes its first contest, whatever time that takes. No other contest
        // has a held callback yet, so nothing of this window is left for a later slice.
        index.index_notified();
        assert!(index.contests.contains_key("abc902"));
        assert_eq!(index.contests.len(), 2, "the others wait for their turn");
        admit_received(&mut index, &[]);
        assert_eq!(accepted(&index), 0, "Home runs nothing");

        save_at(&reopened, "print('home')\n", 2);
        index
            .file_watcher
            .wait_received_for_test(&observed(&reopened));
        wait_directory_received(&index, &root.join("abc904"));
        assert!(index.pending.contains_key("abc904"), "held, not indexed");
        let attached = reopen(&mut index, root, &all[4]);
        assert_eq!(attached.resumed_through, Some(0));
        assert_eq!(accepted(&index), 0, "the reopen absorbed the held save");
        // A late callback of the absorbed write is a duplicate; a new write runs.
        notify(&mut index, &reopened);
        assert_eq!(accepted(&index), 0);
        save_at(&reopened, "print('after')\n", 4);
        admit_received(&mut index, &[&reopened]);
        assert_eq!(accepted(&index), 1);
        index.complete_initialization();
        assert_eq!(index.contests.len(), 6);
    }

    /// Workspace Home during initialization with more held saves than one slice indexes.
    /// However the slices divide them, every save is absorbed once: by the turns in Home, or
    /// by a reopen while the rest of the window is still held.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn home_during_initialization_absorbs_saves_divided_by_slices() {
        for reopen_between_slices in [false, true] {
            home_absorbs_saves_divided_by_slices(reopen_between_slices);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn home_absorbs_saves_divided_by_slices(reopen_between_slices: bool) {
        // At least half of the contests are still held after one slice.
        const HELD: usize = PRIORITY_INDEX_SLICE_ITEMS * 2;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let all = contests(root, (900..=900 + HELD).map(|n| format!("abc{n}")));
        let path = |contest: &Contest| root.join(&contest.contest_id).join("A.py");
        let mut index = initialized_index(root);
        index
            .prepare_and_open(&root.join("abc900"), &all[0])
            .unwrap();
        suspend(&mut index);
        // Only the callbacks below count, each once.
        index.file_watcher.isolate_callbacks_for_test();
        index.file_watcher.take_received();
        let saved = &all[1..];
        for contest in saved {
            save_at(&path(contest), "print('home')\n", 2);
            r1_callback(&index.file_watcher, &path(contest), Instant::now());
        }

        index.index_notified();
        let held = index.file_watcher.notified_pending().len();
        assert!((HELD / 2..HELD).contains(&held), "{held} of {HELD} held");
        assert!(
            index
                .file_watcher
                .take_ready_at(Instant::now() + Duration::from_secs(1))
                .is_none(),
            "the batch waits for the held saves of its window"
        );
        let last = saved
            .iter()
            .rfind(|contest| index.pending.contains_key(&contest.contest_id))
            .unwrap();

        if !reopen_between_slices {
            // The turns go on in Home: they index the rest and take the batch.
            let deadline = Instant::now() + Duration::from_secs(8);
            while index.has_init_work()
                || saved.iter().any(|contest| {
                    let path = observed(&path(contest));
                    let epoch = index.sources[&path].epoch;
                    index.file_watcher.has_pending_source(&path, epoch)
                })
            {
                assert!(Instant::now() < deadline, "Home did not absorb the saves");
                step(&mut index, None);
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(accepted(&index), 0, "Home runs nothing");
        }
        let attached = reopen(&mut index, root, last);
        assert_eq!(attached.resumed_through, Some(0));
        assert_eq!(accepted(&index), 0, "every save of the window was absorbed");

        // Late callbacks of the absorbed writes are duplicates, also for the contests that
        // were still held at the reopen. New writes run.
        for contest in saved {
            notify(&mut index, &path(contest));
        }
        assert_eq!(accepted(&index), 0);
        for (runs, contest) in [last, &saved[0]].into_iter().enumerate() {
            save_at(&path(contest), "print('after')\n", 4);
            r1_callback(
                &index.file_watcher,
                &path(contest),
                Instant::now() - Duration::from_secs(1),
            );
            step(&mut index, None);
            assert_eq!(accepted(&index), runs as u64 + 1);
            assert_eq!(latest(&index).target.scope.contest_id(), contest.contest_id);
        }
        index.complete_initialization();
        assert_eq!(index.contests.len(), all.len());
    }

    /// Stop while the background is reading baselines: the thread ends at the next source,
    /// retires every generation and closes every handle, including those of contests that
    /// were never indexed.
    #[test]
    fn stop_during_background_initialization_retires_and_releases_everything() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "[[paths]]\npattern = '^abc'\npath = 'group'\n");
        let group = root.join("group");
        fs::create_dir(&group).unwrap();
        let all = contests(&group, (900..906).map(|n| format!("abc{n}")));
        let (reached, reach) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let worker = Arc::new(RunWorker::start_workspace().unwrap());
        let watcher = WorkspaceWatcher::start_with_startup_hook_for_test(
            root,
            RunnerConfig::default(),
            worker.clone(),
            Box::new(move |point, _| {
                if let StartupPoint::Baseline(path) = point
                    && path.parent().unwrap().ends_with("abc903")
                {
                    let _ = reached.send(());
                    let _ = released
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(8));
                }
            }),
        )
        .unwrap();
        let (_, results) = watcher
            .attach_registration(&group.join("abc900"), &all[0])
            .unwrap();
        reach.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(watcher.saves().initialization().is_some());
        watcher.request_stop();
        release.send(()).unwrap();
        stop(worker, watcher);
        assert!(!results.is_registered());
        // Windows: no handle below the parent is left open.
        fs::rename(&group, root.join("group moved")).unwrap();
    }

    // P4B: contest-level sample checks on the verifier thread, saves admitted in the order
    // they were processed.

    /// Holds the sample checks of chosen contests on the verifier thread and counts them.
    #[derive(Default)]
    struct CheckGate {
        state: Mutex<GateState>,
        changed: std::sync::Condvar,
    }

    #[derive(Default)]
    struct GateState {
        held: HashSet<String>,
        calls: HashMap<String, usize>,
        cancelled: usize,
        panic_next: HashSet<String>,
    }

    impl CheckGate {
        fn hook(self: &Arc<Self>) -> Arc<VerificationHook> {
            let gate = self.clone();
            Arc::new(move |id: &str, cancelled: &dyn Fn() -> bool| {
                let mut state = gate.state.lock().unwrap();
                *state.calls.entry(id.to_owned()).or_default() += 1;
                gate.changed.notify_all();
                if state.panic_next.remove(id) {
                    drop(state);
                    panic!("sample check thread panicked for test");
                }
                while state.held.contains(id) {
                    if cancelled() {
                        state.cancelled += 1;
                        gate.changed.notify_all();
                        return Err(verifier::cancelled_error());
                    }
                    state = gate
                        .changed
                        .wait_timeout(state, Duration::from_millis(5))
                        .unwrap()
                        .0;
                }
                Ok(())
            })
        }

        fn hold(&self, id: &str) {
            self.state.lock().unwrap().held.insert(id.to_owned());
        }

        fn release(&self, id: &str) {
            self.state.lock().unwrap().held.remove(id);
            self.changed.notify_all();
        }

        fn panic_next(&self, id: &str) {
            self.state.lock().unwrap().panic_next.insert(id.to_owned());
        }

        fn calls(&self, id: &str) -> usize {
            self.state
                .lock()
                .unwrap()
                .calls
                .get(id)
                .copied()
                .unwrap_or(0)
        }

        /// Waits until `id` has been checked (or is being checked) `count` times.
        #[track_caller]
        fn wait_calls(&self, id: &str, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut state = self.state.lock().unwrap();
            while state.calls.get(id).copied().unwrap_or(0) < count {
                assert!(
                    Instant::now() < deadline,
                    "{id} was not checked {count} times"
                );
                state = self
                    .changed
                    .wait_timeout(state, Duration::from_millis(20))
                    .unwrap()
                    .0;
            }
        }

        #[track_caller]
        fn wait_cancelled(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut state = self.state.lock().unwrap();
            while state.cancelled < count {
                assert!(Instant::now() < deadline, "a held check was not cancelled");
                state = self
                    .changed
                    .wait_timeout(state, Duration::from_millis(20))
                    .unwrap()
                    .0;
            }
        }
    }

    /// `large_fixture` with one sample per problem, so the check reads 2 files per problem.
    fn large_fixture_with_samples(root: &Path, id: &str, problems: usize) -> Contest {
        let mut contest = large_fixture(root, id, problems);
        let directory = root.join(id);
        for problem in &mut contest.problems {
            problem.sample_count = 1;
            workspace::save_samples(
                &directory,
                problem,
                &[Sample {
                    input: "1\n".into(),
                    output: "1\n".into(),
                }],
            )
            .unwrap();
        }
        workspace::save_metadata(&directory, &contest).unwrap();
        contest
    }

    fn gated_index(root: &Path, gate: &Arc<CheckGate>) -> WatchIndex {
        let mut index = stepped_index(root);
        index.verification_hook = Some(gate.hook());
        index
    }

    fn waiting(index: &WatchIndex) -> usize {
        index.admissions.len()
    }

    fn reserved(index: &WatchIndex) -> u64 {
        index.status.lock().unwrap().reserved
    }

    /// Takes verdicts until `id`'s check is no longer in progress, without admitting more
    /// than a turn would.
    #[track_caller]
    fn wait_checked(index: &mut WatchIndex, id: &str) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while index
            .contests
            .get(id)
            .is_some_and(|contest| matches!(contest.samples, SampleCheck::Verifying { .. }))
        {
            assert!(Instant::now() < deadline, "{id} check did not finish");
            thread::sleep(Duration::from_millis(2));
            index.advance_admissions().unwrap();
        }
    }

    /// Nobody shows the contests here. Neither a sample check that is not over, nor one that fails,
    /// nor a save that has to wait, nor a write that has no test keeps the mark back.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_change_of_the_debugged_source_is_marked_whatever_becomes_of_its_test() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        fixture(root, "abc481", true);
        break_samples(root, "abc481", BrokenSample::InvalidUtf8);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let debugged = index.debugged.clone();
        let name = SourceName::primary_fixture("A", Language::Python);
        for (id, accepted) in [("abc480", 3), ("abc481", 0)] {
            let path = root.join(id).join("A.py");
            let other = root.join(if id == "abc480" { "abc481" } else { "abc480" });
            debugged.want(Some((id, &name)));

            gate.hold(id);
            for content in ["print(1)\n", "print(2)\n"] {
                index.immediate_remaining = 0;
                fs::write(&path, content).unwrap();
                notify_unsettled(&mut index, &path);
                assert!(debugged.take_changed(), "{id}");
            }
            assert_eq!(waiting(&index), 2);
            // The same content is written again, or another save is noticed late.
            notify_unsettled(&mut index, &path);
            assert!(debugged.take_changed(), "{id}");
            gate.release(id);
            index.settle_admissions();
            assert_eq!(index.status.lock().unwrap().accepted, accepted);

            // Nothing notifies of this one. A pass finds it, once.
            fs::write(&path, "print('found')\n").unwrap();
            for is_new in [true, false] {
                periodic_pass(&mut index);
                assert_eq!(debugged.take_changed(), is_new, "{id}");
            }
            fs::remove_file(&path).unwrap();
            for _ in 0..2 {
                notify_unsettled(&mut index, &path);
                assert!(debugged.take_changed(), "{id}");
            }
            periodic_pass(&mut index);
            assert!(!debugged.take_changed());

            // Other sources, and one that this Watch does not look at.
            fs::write(root.join(id).join("A.2.py"), "print(3)\n").unwrap();
            for source in [other.join("A.py"), root.join(id).join("A.cpp")] {
                fs::write(&source, "other\n").unwrap();
                notify(&mut index, &source);
                fs::remove_file(&source).unwrap();
                notify(&mut index, &source);
            }
            periodic_pass(&mut index);
            assert!(!debugged.take_changed(), "{id}");
            index.status.lock().unwrap().accepted = 0;
        }
    }

    /// With the real watcher thread: a held check of a 150-problem contest leaves the thread
    /// free for an open, a Refresh pause and resume, status reads and another save. The later
    /// save of a verified contest waits for the earlier one and both run in their order.
    #[test]
    fn a_held_sample_check_leaves_the_watch_thread_free_for_commands_and_saves() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let small = contests(root, ["abc100".to_owned(), "abc101".to_owned()]);
        large_fixture_with_samples(root, "abc900", 150);
        let gate = Arc::new(CheckGate::default());
        let worker = Arc::new(RunWorker::start_workspace().unwrap());
        let watcher = Arc::new(
            WorkspaceWatcher::start_with_verification_hook_for_test(
                root,
                RunnerConfig::default(),
                worker.clone(),
                gate.hook(),
            )
            .unwrap(),
        );
        watcher.wait_initialized_for_test().unwrap();
        watcher.isolate_from_backend().unwrap();
        watcher
            .attach_registration(&root.join("abc100"), &small[0])
            .unwrap();
        gate.hold("abc900");
        let large = root.join("abc900/001.py");
        fs::write(&large, "print(1)\n").unwrap();
        watcher.notify_unsettled_for_test(&large).unwrap();
        gate.wait_calls("abc900", 1);
        assert_eq!(watcher.admissions_for_test().unwrap(), (1, 1));
        assert_eq!(
            watcher.status().accepted,
            0,
            "not admitted before its check"
        );
        assert_eq!(watcher.status().reserved, 1, "its place is reserved");
        assert!(
            watcher.saves().latest_after(0).0.is_none(),
            "nothing is published"
        );

        // UI requests are answered while the check is held.
        let (done, answered) = mpsc::channel();
        let requests = watcher.clone();
        let other = small[1].clone();
        let destination = root.join("abc101");
        thread::spawn(move || {
            let attached = requests.attach_registration(&destination, &other).is_ok();
            let paused = requests.pause("abc101").is_ok() && requests.resume("abc101").is_ok();
            let reopened = requests.attach_registration(&destination, &other).is_ok();
            let _ = done.send(attached && paused && reopened);
        });
        assert!(
            answered.recv_timeout(Duration::from_secs(8)).unwrap(),
            "open, pause and resume succeed while a check is held"
        );
        // The reconciliations attached the backend again; only test batches are admitted.
        watcher.isolate_from_backend().unwrap();

        // A later save of a verified contest waits behind the held one.
        let ordinary = root.join("abc101/A.py");
        fs::write(&ordinary, "print(2)\n").unwrap();
        watcher.notify_unsettled_for_test(&ordinary).unwrap();
        assert_eq!(watcher.admissions_for_test().unwrap(), (2, 1));
        assert_eq!(watcher.status().accepted, 0);
        assert_eq!(watcher.status().reserved, 2);

        gate.release("abc900");
        watcher.settle_admissions_for_test().unwrap();
        let status = watcher.status();
        assert_eq!(status.accepted, 2);
        let latest = status.latest_save.unwrap();
        assert_eq!(latest.target.scope.contest_id(), "abc101");
        assert_eq!(latest.sequence, 2);
        let candidate = watcher.saves().latest_after(0).0.unwrap();
        assert_eq!(
            candidate.sequence, 2,
            "the latest save is the view candidate"
        );
        assert!(!watcher.saves().is_current(1));
        assert_eq!(gate.calls("abc900"), 1);
        assert_eq!(
            gate.calls("abc101"),
            0,
            "an opened contest is checked on its view"
        );
        drop(candidate);
        drop(latest);
        let watcher = Arc::into_inner(watcher).unwrap();
        stop(worker, watcher);
    }

    /// A later save never overtakes an earlier one whose check is still in progress, even
    /// when its own contest needs no check; a failed check removes only its own saves; and a
    /// later save of that contest is checked again (P1: no failure is kept). One verifier
    /// thread completes checks in submission order, so "a later check ends first" is a
    /// contest that is already verified (e.g. by its view).
    #[cfg(any(unix, windows))]
    #[test]
    fn saves_run_in_reserved_order_and_a_failed_check_does_not_hold_later_saves() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let broken = fixture(root, "abc481", true);
        let opened = fixture(root, "abc483", true);
        break_samples(root, "abc481", BrokenSample::InvalidUtf8);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        index
            .prepare_and_open(&root.join("abc483"), &opened)
            .unwrap();
        let (failing, held, last) = (
            root.join("abc481/A.py"),
            root.join("abc480/A.py"),
            root.join("abc483/A.py"),
        );

        gate.hold("abc480");
        for path in [&failing, &held, &last] {
            fs::write(path, "print(1)\n").unwrap();
            notify_unsettled(&mut index, path);
        }
        assert_eq!(waiting(&index), 3);
        assert_eq!(reserved(&index), 3);
        gate.wait_calls("abc480", 1);
        wait_checked(&mut index, "abc481");
        assert_eq!(waiting(&index), 2, "the failed save left the queue");
        assert!(warning(&index).contains("abc481"));
        assert!(verified(&index, "abc483"));
        assert_eq!(
            accepted(&index),
            0,
            "a verified contest does not overtake a held save"
        );

        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 2);
        assert_eq!(
            reserved(&index),
            3,
            "the rejected save keeps its number unused"
        );
        let latest = latest(&index);
        assert_eq!(latest.target.scope.contest_id(), "abc483");
        assert_eq!(latest.sequence, 3);
        let saves = SaveReceipts(index.status.clone());
        assert_eq!(saves.latest_after(0).0.unwrap().sequence, 3);
        assert_eq!(saves.latest_after(2).0.unwrap().sequence, 3);

        // Not kept: the next save of the repaired contest is checked again and runs.
        repair_samples(root, &broken);
        fs::write(&failing, "print(2)\n").unwrap();
        notify(&mut index, &failing);
        assert_eq!(accepted(&index), 3);
        assert_eq!(gate.calls("abc481"), 2);
        assert!(!warning(&index).contains("abc481"));
    }

    /// Saves of one contest, to the same or another problem, share the check in progress; a
    /// resave while it is held keeps both requests in order, as two admitted saves would.
    #[test]
    fn saves_of_one_contest_share_its_check_in_progress() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        large_fixture_with_samples(root, "abc900", 90);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let (one, two) = (root.join("abc900/001.py"), root.join("abc900/002.py"));
        gate.hold("abc900");
        save_at(&one, "print(1)\n", 1);
        notify_unsettled(&mut index, &one);
        save_at(&two, "print(2)\n", 1);
        notify_unsettled(&mut index, &two);
        save_at(&one, "print(3)\n", 2);
        notify_unsettled(&mut index, &one);
        // A resave while the check is held is a new write: both saves of 001 wait, as two
        // admitted saves would be queued (the scheduler keeps a problem's latest request).
        assert_eq!(waiting(&index), 3);
        gate.release("abc900");
        index.settle_admissions();
        assert_eq!(gate.calls("abc900"), 1, "one check for every waiting save");
        assert_eq!(accepted(&index), 3);
        assert_eq!(latest(&index).path, one);
        assert_eq!(latest(&index).sequence, 3);
        // Verified: the next save is admitted at once, without a check.
        save_at(&two, "print(4)\n", 3);
        notify_unsettled(&mut index, &two);
        assert_eq!(accepted(&index), 4);
        assert_eq!(waiting(&index), 0);
        assert_eq!(gate.calls("abc900"), 1);
    }

    /// A verdict applies only to the generation and invalidation state it was started for.
    #[test]
    fn a_verdict_for_an_invalidated_or_retired_check_is_not_applied() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let mut contest = fixture(root, "abc480", true);
        fixture(root, "abc483", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let source = root.join("abc480/A.py");

        // A topology notification (e.g. `tests` replaced) during the check: the held verdict
        // is stale and the save waits for a new check.
        gate.hold("abc480");
        fs::write(&source, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &source);
        gate.wait_calls("abc480", 1);
        index
            .process(WorkspaceBatch {
                paths: Vec::new(),
                reconcile: true,
                rescan: false,
                synthetic: true,
                recover: false,
                error: None,
                peak_paths: 0,
            })
            .unwrap();
        gate.wait_cancelled(1);
        gate.wait_calls("abc480", 2);
        assert_eq!(accepted(&index), 0);
        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 1);

        // A Refresh pause retires the generation: its waiting save never runs.
        let verified_before = gate.calls("abc480");
        topology_notification(&mut index);
        gate.hold("abc480");
        fs::write(&source, "print(2)\n").unwrap();
        notify_unsettled(&mut index, &source);
        gate.wait_calls("abc480", verified_before + 1);
        let (reply, result) = mpsc::channel();
        step_unsettled(
            &mut index,
            Some(Command::Pause {
                id: "abc480".into(),
                reply,
            }),
        );
        result.recv().unwrap().unwrap();
        assert_eq!(
            waiting(&index),
            0,
            "the retired generation's save left the queue"
        );
        gate.wait_cancelled(2);
        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 1);
        let (reply, result) = mpsc::channel();
        step(
            &mut index,
            Some(Command::Resume {
                id: "abc480".into(),
                reply,
            }),
        );
        result.recv().unwrap().unwrap();
        index.complete_initialization();

        // Migrate changes the manifest: the reconciliation retires the generation, whose
        // held save never runs, and the new generation starts unverified.
        gate.hold("abc480");
        fs::write(&source, "print(3)\n").unwrap();
        notify_unsettled(&mut index, &source);
        assert_eq!(waiting(&index), 1);
        contest.problems[0].title = "Migrated".into();
        workspace::save_metadata(&root.join("abc480"), &contest).unwrap();
        index.reconcile(None).unwrap();
        index.complete_initialization();
        assert_eq!(waiting(&index), 0);
        assert!(!verified(&index, "abc480"));
        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 1);
    }

    /// The manual switch fence (`accepted_sequence` at commit) covers saves reserved before
    /// it, so a check that ends after a manual switch never moves the view back. A save
    /// reserved after the switch is a candidate as before.
    #[test]
    fn a_manual_switch_fences_saves_reserved_before_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let destination = root.join("abc483");
        let opened = fixture(root, "abc483", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let saves = SaveReceipts(index.status.clone());
        let hidden = root.join("abc480/A.py");
        gate.hold("abc480");
        fs::write(&hidden, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &hidden);

        // The manual switch: open, then commit with the fence read after the open returned.
        index.prepare_and_open(&destination, &opened).unwrap();
        let fence = saves.accepted_sequence();
        assert_eq!(fence, 1);
        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 1);
        assert!(
            saves.latest_after(fence).0.is_none(),
            "a save processed before the switch is not offered after it"
        );

        fs::write(&hidden, "print(2)\n").unwrap();
        notify(&mut index, &hidden);
        assert_eq!(saves.latest_after(fence).0.unwrap().sequence, 2);
    }

    /// A recovered write waits in order like a notification and never becomes the view
    /// candidate; the notification admitted before it stays the candidate.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn recovered_saves_wait_in_order_and_do_not_switch_the_view() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        fixture(root, "abc483", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let (notified, recovered) = (root.join("abc480/A.py"), root.join("abc483/A.py"));
        gate.hold("abc480");
        fs::write(&notified, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &notified);
        // A lost notification: the pass recovers the write behind the waiting save.
        fs::write(&recovered, "print(2)\n").unwrap();
        lose_directory_notifications(&index.file_watcher, &root.join("abc483"));
        index.recovery_requested = true;
        while index.has_recovery_work() {
            index.advance_recovery(SourceEvent::Recovery).unwrap();
        }
        assert_eq!(waiting(&index), 2);
        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 2);
        assert_eq!(latest(&index).origin, SaveOrigin::Reconciliation);
        let candidate = SaveReceipts(index.status.clone())
            .latest_after(0)
            .0
            .unwrap();
        assert_eq!(candidate.target.scope.contest_id(), "abc480");
        assert_eq!(candidate.origin, SaveOrigin::Notification);
        // A later pass does not admit the recovered write again.
        periodic_pass(&mut index);
        assert_eq!(accepted(&index), 2);
    }

    /// Home ends the session with the saves still waiting: they are absorbed, their late
    /// verdict admits nothing, the reopen does not run them, and a late callback of the same
    /// write is deduplicated. A new save after the reopen runs.
    #[test]
    fn home_discards_saves_waiting_for_a_check_and_the_reopen_never_runs_them() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let opened = fixture(root, "abc483", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let source = root.join("abc480/A.py");
        gate.hold("abc480");
        save_at(&source, "print(1)\n", 1);
        notify_unsettled(&mut index, &source);
        gate.wait_calls("abc480", 1);
        suspend(&mut index);
        assert_eq!(waiting(&index), 0);
        gate.wait_cancelled(1);
        gate.release("abc480");
        index.settle_admissions();
        let attached = reopen(&mut index, root, &opened);
        assert_eq!(
            attached.resumed_through,
            Some(1),
            "the absorbed save is fenced"
        );
        index.settle_admissions();
        assert_eq!(accepted(&index), 0);
        notify(&mut index, &source);
        assert_eq!(accepted(&index), 0, "a late callback of the absorbed write");
        save_at(&source, "print(2)\n", 2);
        notify(&mut index, &source);
        assert_eq!(accepted(&index), 1);
        assert_eq!(gate.calls("abc480"), 2, "the new session checks again");
        let saves = SaveReceipts(index.status.clone());
        assert_eq!(saves.latest_after(1).0.unwrap().sequence, 2);
    }

    /// With the real watcher thread and `WorkspaceRuns`-like ownership: stop while a check
    /// is held returns without waiting for the hold, cancels the check and ends the thread.
    #[test]
    fn stop_while_a_check_is_held_cancels_it_and_returns() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let gate = Arc::new(CheckGate::default());
        let worker = Arc::new(RunWorker::start_workspace().unwrap());
        let watcher = WorkspaceWatcher::start_with_verification_hook_for_test(
            root,
            RunnerConfig::default(),
            worker.clone(),
            gate.hook(),
        )
        .unwrap();
        watcher.wait_initialized_for_test().unwrap();
        watcher.isolate_from_backend().unwrap();
        gate.hold("abc480");
        let source = root.join("abc480/A.py");
        fs::write(&source, "print(1)\n").unwrap();
        watcher.notify_unsettled_for_test(&source).unwrap();
        gate.wait_calls("abc480", 1);
        let started = Instant::now();
        stop(worker, watcher);
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(gate.state.lock().unwrap().cancelled, 1);
        // Windows: neither thread keeps a handle below the contest.
        fs::rename(root.join("abc480"), root.join("abc480-moved")).unwrap();
    }

    /// A verifier thread that ends without a verdict (a panic) rejects the saves waiting for
    /// it, like a check that could not complete, and a new thread serves the next save.
    #[test]
    fn a_verifier_that_ends_unexpectedly_rejects_its_saves_and_is_replaced() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let opened = fixture(root, "abc483", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        index
            .prepare_and_open(&root.join("abc483"), &opened)
            .unwrap();
        let (lost, after) = (root.join("abc480/A.py"), root.join("abc483/A.py"));
        gate.panic_next("abc480");
        fs::write(&lost, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &lost);
        fs::write(&after, "print(2)\n").unwrap();
        notify_unsettled(&mut index, &after);
        let deadline = Instant::now() + Duration::from_secs(8);
        while waiting(&index) == 2 {
            assert!(
                Instant::now() < deadline,
                "the lost verdict was not detected"
            );
            thread::sleep(Duration::from_millis(5));
            index.advance_admissions().unwrap();
        }
        index.settle_admissions();
        assert!(warning(&index).contains("cannot verify samples"));
        assert_eq!(accepted(&index), 1, "the later save is not held forever");
        assert_eq!(latest(&index).target.scope.contest_id(), "abc483");
        fs::write(&lost, "print(3)\n").unwrap();
        notify(&mut index, &lost);
        assert_eq!(accepted(&index), 2);
        assert_eq!(gate.calls("abc480"), 2);
        assert!(!warning(&index).contains("abc480"));
    }

    /// P4A: background initialization continues while a check is held, and a save of a
    /// contest indexed meanwhile waits behind the earlier one.
    #[test]
    fn background_initialization_continues_while_a_check_is_held() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let all = contests(root, (900..906).map(|n| format!("abc{n}")));
        let gate = Arc::new(CheckGate::default());
        let mut index = initialized_index(root);
        index.verification_hook = Some(gate.hook());
        // Use only the synthetic saves below. A native topology callback can make
        // settle_admissions drain a native batch containing the same writes.
        index.file_watcher.isolate_callbacks_for_test();
        index.file_watcher.drop_notifications();
        index
            .prepare_and_open(&root.join("abc900"), &all[0])
            .unwrap();
        assert_eq!(progress(&index), Some((1, 6)));
        index.index_pending("abc901");
        index.take_baselines_of(index.contests["abc901"].epoch);
        #[cfg(target_os = "macos")]
        index.sync_macos_registrations(Some("abc901")).unwrap();
        gate.hold("abc901");
        let held = root.join("abc901/A.py");
        save_at(&held, "print(1)\n", 1);
        notify_unsettled(&mut index, &held);
        gate.wait_calls("abc901", 1);
        // The background slices of the watch thread, without native batches.
        let mut slices = 0;
        while index.has_init_work() {
            index.advance_initialization().unwrap();
            index.advance_admissions().unwrap();
            slices += 1;
            assert!(slices < 1000, "initialization did not finish");
        }
        assert_eq!(waiting(&index), 1);
        assert_eq!(
            index.contests.len(),
            6,
            "initialized while the check was held"
        );
        assert_eq!(progress(&index), None);
        let later = root.join("abc905/A.py");
        save_at(&later, "print(2)\n", 2);
        notify_unsettled(&mut index, &later);
        assert_eq!(waiting(&index), 2, "both synthetic saves are queued");
        assert_eq!(accepted(&index), 0);
        gate.release("abc901");
        index.settle_admissions();
        assert_eq!(accepted(&index), 2);
        assert_eq!(latest(&index).target.scope.contest_id(), "abc905");
    }

    fn r1_callback(watcher: &WorkspaceFileWatcher, path: &Path, at: Instant) {
        use notify::event::{CreateKind, Event, EventKind};
        watcher.record_callback_for_test(
            Event::new(EventKind::Create(CreateKind::File)).add_path(observed(path)),
            at,
        );
    }

    #[test]
    fn r1_samples_broken_after_view_preparation_are_rejected_at_first_attach() {
        for change in ["encoding", "missing directory", "missing pair", "link"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            config(root, "");
            let contest = fixture(root, "abc480", true);
            let destination = root.join("abc480");
            assert!(matches!(
                workspace::check_contest_samples(&destination, &contest).unwrap(),
                workspace::TestsHealth::Healthy
            ));
            match change {
                "encoding" => break_samples(root, "abc480", BrokenSample::InvalidUtf8),
                "missing directory" => fs::remove_dir_all(destination.join("tests/A")).unwrap(),
                "missing pair" => break_samples(root, "abc480", BrokenSample::Missing),
                "link" => break_samples(root, "abc480", BrokenSample::Link),
                _ => unreachable!(),
            }
            let mut index = stepped_index(root);
            let error = index.attach(&destination, &contest).err().expect(change);
            if change != "link" {
                assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{change}");
            }
            assert!(!verified(&index, "abc480"));
        }
    }

    #[test]
    fn r1_due_topology_invalidates_a_ready_verdict() {
        r1_topology_before_verdict(true);
    }

    #[test]
    fn r1_topology_inside_fixed_window_invalidates_a_ready_verdict() {
        r1_topology_before_verdict(false);
    }

    fn r1_topology_before_verdict(due: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = large_fixture_with_samples(root, "abc480", 2);
        let destination = root.join("abc480");
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        index.reconcile(None).unwrap();
        index.file_watcher.isolate_callbacks_for_test();
        index.file_watcher.take_received();
        let (wake, woke) = mpsc::sync_channel(1);
        index.wake = Some(wake);
        fs::write(destination.join("001.py"), "print(1)\n").unwrap();
        notify_unsettled(&mut index, &destination.join("001.py"));
        let wake = woke.recv_timeout(Duration::from_secs(5)).unwrap();
        fs::rename(destination.join("tests"), root.join("tests-old")).unwrap();
        fs::create_dir(destination.join("tests")).unwrap();
        let at = Instant::now()
            - if due {
                Duration::from_secs(1)
            } else {
                Duration::ZERO
            };
        r1_callback(&index.file_watcher, &destination.join("tests"), at);
        step_unsettled(&mut index, Some(wake));
        assert_eq!(
            accepted(&index),
            0,
            "stale verdict admitted a save, due={due}"
        );
        assert!(index.status.lock().unwrap().latest_notification.is_none());
        // Keep the fixed window deterministic without sleeping or applying the verdict in
        // a test-only order. A repaired save should be admitted after the normal batch.
        let batch = index
            .file_watcher
            .take_ready_at(Instant::now() + Duration::from_secs(1));
        if let Some(batch) = batch {
            index.process(batch).unwrap();
        }
        index.settle_admissions();
        assert_eq!(accepted(&index), 0);
        for problem in &contest.problems {
            workspace::save_samples(
                &destination,
                problem,
                &[Sample {
                    input: "1\n".into(),
                    output: "1\n".into(),
                }],
            )
            .unwrap();
        }
        fs::write(destination.join("001.py"), "print(2)\n").unwrap();
        notify(&mut index, &destination.join("001.py"));
        assert_eq!(accepted(&index), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn r1_verifier_replacement_resolves_old_tokens() {
        for retire in [false, true] {
            r1_verifier_replacement(retire);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn r1_verifier_replacement(retire: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        fixture(root, "abc483", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        gate.panic_next("abc480");
        let a = root.join("abc480/A.py");
        let b = root.join("abc483/A.py");
        fs::write(&a, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &a);
        assert!(matches!(
            index
                .verifier
                .as_ref()
                .unwrap()
                .take_within(Duration::from_secs(5)),
            verifier::Taken::Ended
        ));
        if retire {
            index.retire("abc480").unwrap();
        }
        // A second path in a batch requests a check before WatchIndex polls the dead receiver.
        fs::write(&b, "print(2)\n").unwrap();
        notify_unsettled(&mut index, &b);
        wait_checked(&mut index, "abc483");
        assert!(verified(&index, "abc483"));
        assert!(
            !index
                .contests
                .get("abc480")
                .is_some_and(|contest| matches!(contest.samples, SampleCheck::Verifying { .. }))
        );
        assert_eq!(waiting(&index), 0);
        assert_eq!(accepted(&index), 1);
        assert_eq!(latest(&index).target.scope.contest_id(), "abc483");
    }

    /// Saves of `abc480` (sequence 1), `abc481` (2) and `abc482` (3). The verifier panics on
    /// `abc481` after sending `abc480`'s verdict, and `abc482` is saved once it has ended.
    fn r1_replaced_worker_index(root: &Path) -> WatchIndex {
        config(root, "");
        let gate = Arc::new(CheckGate::default());
        for id in ["abc480", "abc481", "abc482"] {
            fixture(root, id, true);
        }
        let mut index = gated_index(root, &gate);
        gate.panic_next("abc481");
        for id in ["abc480", "abc481"] {
            let source = root.join(id).join("A.py");
            fs::write(&source, "print(1)\n").unwrap();
            notify_unsettled(&mut index, &source);
        }
        assert!(
            index
                .verifier
                .as_ref()
                .unwrap()
                .wait_for_exit(Duration::from_secs(5))
        );
        index
    }

    /// The saves expected to be admitted, by sequence, in order.
    const R1_ADMITTED: [u64; 2] = [1, 3];

    /// Checks a state between turns: the first `accepted` expected saves were admitted, in
    /// order and once each, and the rest still wait in order. `abc481`'s rejected save may
    /// still be queued until its failure is applied.
    #[track_caller]
    fn assert_r1_admitted_prefix(index: &WatchIndex) {
        let accepted = usize::try_from(accepted(index)).unwrap();
        assert!(accepted <= R1_ADMITTED.len(), "a save was admitted twice");
        let queued: Vec<u64> = index
            .admissions
            .iter()
            .map(|admission| admission.sequence.unwrap())
            .filter(|sequence| *sequence != 2)
            .collect();
        assert_eq!(queued, R1_ADMITTED[accepted..], "saves wait in their order");
        if let Some(last) = accepted.checked_sub(1) {
            assert_eq!(latest(index).sequence, R1_ADMITTED[last]);
        }
        assert_eq!(reserved(index), 3, "admission takes no new sequence");
    }

    /// After every queued save is admitted, further turns admit nothing more.
    #[track_caller]
    fn assert_r1_admitted_all(index: &mut WatchIndex) {
        assert!(verified(index, "abc480"));
        assert!(!verified(index, "abc481"));
        assert_eq!(accepted(index), 2);
        assert_eq!(waiting(index), 0);
        assert_r1_admitted_prefix(index);
        assert_eq!(latest(index).target.scope.contest_id(), "abc482");
        assert!(!index.advance_admissions().unwrap());
        assert_eq!(accepted(index), 2, "no save is admitted twice");
    }

    /// Verdicts sent before the verifier failed are applied. The turn that applies the last
    /// verdict admits the saves it unblocks, or leaves them to the next turn when its
    /// admission slice has run out. Either way they are admitted in order, once each.
    #[test]
    fn r1_worker_replacement_applies_verdicts_sent_before_its_failure() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut index = r1_replaced_worker_index(root);
        let source = root.join("abc482/A.py");
        fs::write(&source, "print(2)\n").unwrap();
        notify_unsettled(&mut index, &source);
        assert_r1_admitted_prefix(&index);
        wait_checked(&mut index, "abc482");
        assert!(verified(&index, "abc480"));
        assert!(!verified(&index, "abc481"));
        assert_r1_admitted_prefix(&index);

        index.settle_admissions();
        assert_r1_admitted_all(&mut index);
    }

    /// Deterministic carry-over: every verdict uses up the admission slice of its turn. That
    /// turn admits nothing and reports more work, and the next turn admits what it unblocked.
    #[test]
    fn r1_worker_replacement_admits_verdicts_left_by_an_expired_slice_on_the_next_turn() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut index = r1_replaced_worker_index(root);
        let applied = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        index.verdict_hook = Some(Box::new({
            let applied = applied.clone();
            move || {
                // The slice deadline was set before this verdict: it has passed on return.
                thread::sleep(ADMISSION_SLICE_TIME);
                applied.fetch_add(1, Ordering::SeqCst);
            }
        }));
        let source = root.join("abc482/A.py");
        fs::write(&source, "print(2)\n").unwrap();
        notify_unsettled(&mut index, &source);
        assert_r1_admitted_prefix(&index);

        let deadline = Instant::now() + Duration::from_secs(8);
        let mut carried = 0;
        let mut last_verdict_turn = None;
        let mut turn = 0;
        while accepted(&index) < 2 {
            assert!(Instant::now() < deadline, "saves were not admitted");
            let (verdicts, before) = (applied.load(Ordering::SeqCst), accepted(&index));
            let more = index.advance_admissions().unwrap();
            assert_r1_admitted_prefix(&index);
            if applied.load(Ordering::SeqCst) > verdicts {
                assert_eq!(accepted(&index), before, "an expired slice admits nothing");
                assert!(more, "an expired slice leaves its saves to the next turn");
                if verified(&index, "abc482") {
                    last_verdict_turn = Some(turn);
                }
            } else if accepted(&index) > before {
                carried += 1;
                if accepted(&index) == 2 {
                    assert_eq!(
                        last_verdict_turn,
                        Some(turn - 1),
                        "the turn after the last verdict admits the rest"
                    );
                }
            } else {
                thread::sleep(Duration::from_millis(2));
            }
            turn += 1;
        }
        assert!(carried >= 1);
        assert_r1_admitted_all(&mut index);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn r1_held_old_directory_callback_cannot_run_its_replacement() {
        for home in [false, true] {
            r1_held_callback_after_replacement(home);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn r1_held_callback_after_replacement(home: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", false);
        let path = root.join("abc480/A.py");
        fs::write(&path, "print(0)\n").unwrap();
        let mut index = initialized_index(root);
        if home {
            index.suspend().unwrap();
        }
        index.file_watcher.isolate_callbacks_for_test();
        index.file_watcher.take_received();
        fs::write(&path, "print(1)\n").unwrap();
        r1_callback(&index.file_watcher, &path, Instant::now());
        let old = index.pending["abc480"].route.destination_identity().clone();
        fs::rename(root.join("abc480"), root.join("previous")).unwrap();
        workspace::save_metadata(&root.join("abc480"), &contest).unwrap();
        fs::write(&path, "print(2)\n").unwrap();
        index.reconcile(None).unwrap();
        assert_ne!(index.pending["abc480"].route.destination_identity(), &old);
        index.index_notified();
        if let Some(batch) = index.file_watcher.take_received() {
            index.process(batch).unwrap();
        }
        index.settle_admissions();
        assert_eq!(accepted(&index), 0);
        assert!(index.status.lock().unwrap().latest_notification.is_none());
        if home {
            index.attach(&root.join("abc480"), &contest).unwrap();
        }
        fs::write(&path, "print(3)\n").unwrap();
        r1_callback(
            &index.file_watcher,
            &path,
            Instant::now() - Duration::from_secs(1),
        );
        index.index_notified();
        if let Some(batch) = index
            .file_watcher
            .take_ready_at(Instant::now() + Duration::from_secs(1))
        {
            index.process(batch).unwrap();
        }
        step(&mut index, None);
        assert_eq!(accepted(&index), 1);
        assert!(index.status.lock().unwrap().latest_notification.is_some());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn r1_reopen_absorbs_callbacks_received_during_attachment() {
        for indexed in [false, true] {
            r1_callback_during_reattach(indexed);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn r1_callback_during_reattach(indexed: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let reopened = fixture(root, "abc480", false);
        fixture(root, "abc483", false);
        let saved = root.join("abc483/A.py");
        fs::write(&saved, "print(0)\n").unwrap();
        let mut index = initialized_index(root);
        if indexed {
            index.index_pending("abc483");
            index.take_baselines_of(index.contests["abc483"].epoch);
        }
        index.suspend().unwrap();
        index.file_watcher.isolate_callbacks_for_test();
        index.file_watcher.take_received();
        let saved_path = saved.clone();
        let (reached, did_reach) = mpsc::channel();
        index.startup_hook = Some(Box::new(once_at(
            |point| matches!(point, StartupPoint::Baseline(_)),
            move |watcher| {
                fs::write(&saved_path, "print(9)\n").unwrap();
                r1_callback(watcher, &saved_path, Instant::now());
                reached.send(()).unwrap();
            },
        )));
        let attached = index.attach(&root.join("abc480"), &reopened).unwrap();
        did_reach.try_recv().expect("write during suspended attach");
        assert_eq!(attached.resumed_through, Some(0));
        step(&mut index, None);
        assert_eq!(
            accepted(&index),
            0,
            "the callback was already delivered while admission was suspended"
        );
        assert!(index.status.lock().unwrap().latest_notification.is_none());
        fs::write(&saved, "print(10)\n").unwrap();
        r1_callback(
            &index.file_watcher,
            &saved,
            Instant::now() - Duration::from_secs(1),
        );
        step(&mut index, None);
        assert_eq!(accepted(&index), 1);
    }

    #[test]
    fn r1_invalidation_between_verdict_and_commit_fences_every_admission_effect() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        index.reconcile(None).unwrap();
        index.file_watcher.isolate_callbacks_for_test();
        index.file_watcher.take_received();
        let (wake, woke) = mpsc::sync_channel(1);
        index.wake = Some(wake);
        let source = destination.join("A.py");
        fs::write(&source, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &source);
        let wake = woke.recv_timeout(Duration::from_secs(5)).unwrap();
        let tests = destination.join("tests");
        index.before_admit = Some(Box::new(move |watcher| {
            r1_callback(watcher, &tests, Instant::now());
        }));
        step_unsettled(&mut index, Some(wake));
        assert!(index.before_admit.is_none());
        assert_eq!(accepted(&index), 0);
        assert_eq!(waiting(&index), 1);
        assert!(index.status.lock().unwrap().pending_notification.is_none());
        assert!(index.status.lock().unwrap().latest_notification.is_none());
        assert_eq!(index.contests["abc480"].context.generation.next_run_id(), 1);
        let batch = index
            .file_watcher
            .take_ready_at(Instant::now() + Duration::from_secs(1))
            .unwrap();
        index.process(batch).unwrap();
        index.settle_admissions();
        assert_eq!(gate.calls(&contest.contest_id), 2);
        assert_eq!(accepted(&index), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn r1_deferred_save_rechecks_replaced_manifest_and_recovery() {
        for recovery in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            config(root, "");
            let contest = fixture(root, "abc480", true);
            let destination = root.join("abc480");
            let mut index = stepped_index(root);
            let (wake, woke) = mpsc::sync_channel(1);
            index.wake = Some(wake);
            let source = destination.join("A.py");
            fs::write(&source, "print(1)\n").unwrap();
            notify_unsettled(&mut index, &source);
            let wake = woke.recv_timeout(Duration::from_secs(5)).unwrap();
            if recovery {
                let staging = destination.join(".atc-refresh-r1");
                fs::create_dir_all(staging.join("previous-tests")).unwrap();
            } else {
                let manifest = destination.join(".atc/contest.toml");
                fs::rename(&manifest, root.join("previous.toml")).unwrap();
                workspace::save_metadata(&destination, &contest).unwrap();
            }
            // No notification or manifest poll has reported the external operation.
            step_unsettled(&mut index, Some(wake));
            assert_eq!(accepted(&index), 0);
            assert!(index.status.lock().unwrap().latest_notification.is_none());
        }
    }

    #[test]
    fn r1_replaces_a_verdict_for_an_unreported_tests_directory_swap() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let destination = root.join("abc480");
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        break_samples(root, "abc480", BrokenSample::Missing);
        let (wake, woke) = mpsc::sync_channel(1);
        index.wake = Some(wake);
        let source = destination.join("A.py");
        fs::write(&source, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &source);
        let wake = woke.recv_timeout(Duration::from_secs(5)).unwrap();
        fs::rename(destination.join("tests"), root.join("previous-tests")).unwrap();
        workspace::save_samples(
            &destination,
            &contest.problems[0],
            &[Sample {
                input: "1\n".into(),
                output: "1\n".into(),
            }],
        )
        .unwrap();
        step_unsettled(&mut index, Some(wake));
        index.settle_admissions();
        assert_eq!(gate.calls("abc480"), 2);
        assert_eq!(accepted(&index), 1);
    }

    #[test]
    fn r2_repeated_saves_have_a_bounded_reservation_queue() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let other = fixture(root, "abc481", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        index.admission_limit = 4;
        let other_dir = root.join("abc481");
        index.prepare_and_open(&other_dir, &other).unwrap();
        let first = root.join("abc480/A.py");
        fs::write(&first, "print(0)\n").unwrap();
        gate.hold("abc480");
        notify_unsettled(&mut index, &first);
        gate.wait_calls("abc480", 1);
        for number in 1..12 {
            let path = other_dir.join("A.py");
            fs::write(&path, format!("print({number})\n")).unwrap();
            notify_unsettled(&mut index, &path);
        }
        assert!(
            waiting(&index) <= 4,
            "held reservations: {}",
            waiting(&index)
        );
        assert_eq!(accepted(&index), 0);
        assert_eq!(reserved(&index), 4);
        assert!(warning(&index).contains("overloaded"));
        let (reply, checked) = mpsc::channel();
        let started = Instant::now();
        step_unsettled(&mut index, Some(Command::Admissions(reply)));
        assert_eq!(checked.try_recv().unwrap().unwrap().0, 4);
        eprintln!(
            "r2 saturated reservations: {} entries, {} estimated bytes, command turn {:?}",
            waiting(&index),
            index.admission_bytes,
            started.elapsed()
        );
        gate.release("abc480");
        index.settle_admissions();
        assert_eq!(accepted(&index), 4);
        step(&mut index, None);
        finish_pass(&mut index);
        assert_eq!(accepted(&index), 5, "recover the final changed fingerprint");
        assert!(
            SaveReceipts(index.status.clone())
                .latest_after(4)
                .0
                .is_none()
        );
    }

    #[test]
    fn r2_home_absorbs_overload_rejections_before_reopening() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let other = fixture(root, "abc481", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        index.admission_limit = 1;
        let first = root.join("abc480/A.py");
        let second_dir = root.join("abc481");
        let second = second_dir.join("A.py");
        gate.hold("abc480");
        fs::write(&first, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &first);
        gate.wait_calls("abc480", 1);
        fs::write(&second, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &second);
        let (reply, done) = mpsc::channel();
        // Suspend and reopen with no recovery pass between them.
        let started = Instant::now();
        index.handle(Command::Suspend(reply));
        done.try_recv().unwrap().unwrap();
        eprintln!("r2 saturated Home suspension: {:?}", started.elapsed());
        index.attach(&second_dir, &other).unwrap();
        step(&mut index, None);
        finish_pass(&mut index);
        notify(&mut index, &second);
        assert_eq!(accepted(&index), 0, "a received write was already absorbed");
        fs::write(&second, "print(2)\n").unwrap();
        notify(&mut index, &second);
        assert_eq!(accepted(&index), 1);
    }

    #[test]
    fn r2_retiring_before_baselines_removes_queued_fingerprints() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let mut index = initialized_index(root);
        for _ in 0..4 {
            index.reconcile(None).unwrap();
            index.index_pending("abc480");
            assert_eq!(index.unstamped.len(), index.sources.len());
            assert!(!index.unstamped.is_empty());
            index.retire("abc480").unwrap();
            assert!(index.unstamped.is_empty(), "retired baselines still queued");
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn r2_notified_indexing_is_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        for id in 480..488 {
            fixture(root, &format!("abc{id}"), false);
        }
        let mut index = initialized_index(root);
        index.file_watcher.isolate_callbacks_for_test();
        for id in (480..488).rev() {
            let source = root.join(format!("abc{id}/A.py"));
            fs::write(&source, "print(0)\n").unwrap();
            r1_callback(&index.file_watcher, &source, Instant::now());
        }
        index.index_notified();
        assert!(
            (1..=4).contains(&index.contests.len()),
            "indexed {} contests",
            index.contests.len()
        );
        assert!(
            index.contests.contains_key("abc487"),
            "first callback must be indexed first"
        );
        let source = root.join("abc487/A.py");
        let after_window = Instant::now() + Duration::from_secs(1);
        assert!(
            index.file_watcher.take_ready_at(after_window).is_none(),
            "a partial window cannot publish an earlier automatic view"
        );
        r1_callback(&index.file_watcher, &source, Instant::now());
        assert!(
            index.file_watcher.take_ready_at(after_window).is_none(),
            "a later indexed callback cannot overtake held callbacks"
        );
        let (reply, status) = mpsc::channel();
        step_unsettled(&mut index, Some(Command::Admissions(reply)));
        assert_eq!(status.try_recv().unwrap().unwrap().0, 0);
        while !index.pending.is_empty() {
            index.index_notified();
        }
        let batch = index.file_watcher.take_ready_at(after_window).unwrap();
        assert_eq!(batch.paths.last().unwrap().path, observed(&source));
    }

    #[test]
    fn r2_ready_reservations_are_admitted_in_slices() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let gate = Arc::new(CheckGate::default());
        let mut index = gated_index(root, &gate);
        let directory = root.join("abc480");
        let source = directory.join("A.py");
        gate.hold("abc480");
        for number in 0..52 {
            fs::write(&source, format!("print({number})\n")).unwrap();
            notify_unsettled(&mut index, &source);
        }
        gate.wait_calls("abc480", 1);
        index.prepare_and_open(&directory, &contest).unwrap();
        index.advance_admissions().unwrap();
        assert!(
            (1..=24).contains(&accepted(&index)),
            "admitted {} saves in a slice",
            accepted(&index)
        );
        assert!(matches!(
            SaveReceipts(index.status.clone()).latest_after(0),
            (None, true)
        ));
        index.settle_admissions();
        assert_eq!(accepted(&index), 52);
        assert_eq!(
            SaveReceipts(index.status.clone())
                .latest_after(0)
                .0
                .unwrap()
                .sequence,
            52
        );
    }

    #[test]
    fn r2_cancelled_jobs_are_replaced_while_the_verifier_is_blocked() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        for id in ["abc480", "abc481"] {
            fixture(root, id, true);
            fs::write(root.join(id).join("A.py"), "print(0)\n").unwrap();
        }
        let mut index = stepped_index(root);
        let (entered, checking) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        index.verification_hook = Some(Arc::new(move |id, _| {
            if id == "abc480" && entered.send(()).is_ok() {
                // Deliberately model a file operation that cannot check cancellation.
                let _ = blocked.lock().unwrap().recv_timeout(Duration::from_secs(8));
            }
            Ok(())
        }));
        let first = root.join("abc480/A.py");
        let second = root.join("abc481/A.py");
        fs::write(&first, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &first);
        checking.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(checking);
        for revision in 1..=12 {
            topology_notification(&mut index);
            fs::write(&second, format!("print({revision})\n")).unwrap();
            notify_unsettled(&mut index, &second);
            assert!(index.verifier.as_ref().unwrap().pending_jobs() <= 2);
        }
        let (reply, done) = mpsc::channel();
        step_unsettled(&mut index, Some(Command::Suspend(reply)));
        done.try_recv().unwrap().unwrap();
        assert_eq!(waiting(&index), 0);
        assert_eq!(index.admission_bytes, 0);
        assert_eq!(index.verifier.as_ref().unwrap().pending_jobs(), 0);
        release.send(()).unwrap();

        let replacement = fixture(root, "abc481", true);
        index.attach(&root.join("abc481"), &replacement).unwrap();
        fs::write(&second, "print(2)\n").unwrap();
        notify(&mut index, &second);
        assert_eq!(accepted(&index), 1);
    }

    #[test]
    fn r2_verifier_spawn_failure_does_not_consume_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let mut index = stepped_index(root);
        let source = root.join("abc480/A.py");
        fs::write(&source, "print(1)\n").unwrap();
        index.fail_verifier_spawn = true;
        notify_unsettled(&mut index, &source);
        assert!(warning(&index).contains("sample verifier spawn failed"));
        assert_eq!(waiting(&index), 0);
        assert_eq!(index.admission_bytes, 0);
        assert_eq!(accepted(&index), 0);
        fs::write(&source, "print(2)\n").unwrap();
        notify(&mut index, &source);
        assert_eq!(accepted(&index), 1);
    }

    #[test]
    fn r2_full_verdict_queue_can_be_stopped_without_draining() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let index = stepped_index(root);
        let context = index.contests["abc480"].context.clone();
        let (entered, checking) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let (wake, published) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let verifier = SampleVerifier::spawn(
            Arc::new(()),
            move || {
                let _ = wake.send(());
            },
            Some(Arc::new(move |_, _| {
                let _ = entered.send(());
                let _ = blocked.lock().unwrap().recv_timeout(Duration::from_secs(8));
                Ok(())
            })),
        )
        .unwrap();
        let submit = |token| {
            verifier.submit(Job {
                token,
                context: context.clone(),
                cancel: Arc::new(AtomicBool::new(false)),
            })
        };
        assert!(matches!(submit(0), Submit::Queued));
        checking.recv_timeout(Duration::from_secs(5)).unwrap();
        for token in 1..=8 {
            assert!(matches!(submit(token), Submit::Queued));
        }
        assert!(matches!(submit(9), Submit::Full));
        assert_eq!(verifier.pending_jobs(), 8);
        for _ in 0..8 {
            release.send(()).unwrap();
            published.recv_timeout(Duration::from_secs(5)).unwrap();
            checking.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        // The ninth check can finish, but the worker cannot publish a verdict until
        // one is consumed. Stop must unblock the sender without taking any verdict.
        release.send(()).unwrap();
        assert!(published.try_recv().is_err());
        verifier.stop(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn r2_full_run_ingress_keeps_the_save_only_reserved() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        let contest = fixture(root, "abc480", true);
        let mut index = stepped_index(root);
        index.attach(&root.join("abc480"), &contest).unwrap();
        let permits: Vec<_> =
            std::iter::from_fn(|| index.worker.reserve_workspace_save()).collect();
        assert_eq!(permits.len(), 128);
        let source = root.join("abc480/A.py");
        fs::write(&source, "print(1)\n").unwrap();
        notify_unsettled(&mut index, &source);
        assert_eq!(waiting(&index), 1);
        assert_eq!(accepted(&index), 0);
        assert!(
            SaveReceipts(index.status.clone())
                .latest_after(0)
                .0
                .is_none()
        );
        drop(permits);
        step(&mut index, None);
        assert_eq!(waiting(&index), 0);
        assert_eq!(accepted(&index), 1);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn r2_stop_timeouts_share_a_slot_until_both_workers_exit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        config(root, "");
        fixture(root, "abc480", true);
        let source = root.join("abc480/A.py");
        fs::write(&source, "print(0)\n").unwrap();

        let slot = WorkspaceWatchSlot::default();
        let worker = Arc::new(RunWorker::start_workspace().unwrap());
        let (entered, checking) = mpsc::channel();
        let (verify_release, verify_wait) = mpsc::channel();
        let (release_entered, releasing) = mpsc::channel();
        let (handle_release, handle_wait) = mpsc::channel();
        let watch = WorkspaceWatcher::start_with(
            root,
            RunnerConfig::default(),
            worker.clone(),
            slot.reserve().unwrap(),
            move |index| {
                index.verifier_stop_limit = Duration::from_millis(25);
                index.release_limit = Duration::from_millis(25);
                let verify_wait = Mutex::new(verify_wait);
                index.verification_hook = Some(Arc::new(move |_, _| {
                    let _ = entered.send(());
                    let _ = verify_wait
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(8));
                    Ok(())
                }));
                index.file_watcher.hold_release_for_test(move || {
                    let _ = release_entered.send(());
                    let _ = handle_wait.recv_timeout(Duration::from_secs(8));
                });
            },
        )
        .unwrap();
        watch.wait_initialized_for_test().unwrap();
        fs::write(&source, "print(1)\n").unwrap();
        watch.notify_unsettled_for_test(&source).unwrap();
        checking.recv_timeout(Duration::from_secs(5)).unwrap();
        let started = Instant::now();
        let error = watch.stop().unwrap_err();
        eprintln!(
            "r2 simulated shutdown returned after {:?}",
            started.elapsed()
        );
        assert!(error.to_string().contains("sample check did not stop"));
        assert!(error.to_string().contains("were not confirmed closed"));
        releasing.recv_timeout(Duration::from_secs(5)).unwrap();
        for _ in 0..8 {
            assert_eq!(
                slot.reserve().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        verify_release.send(()).unwrap();
        assert_eq!(
            slot.reserve().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        handle_release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let lifetime = loop {
            match slot.reserve() {
                Ok(lifetime) => break lifetime,
                Err(error) => {
                    assert!(Instant::now() < deadline, "{error}");
                    thread::yield_now();
                }
            }
        };
        WorkspaceWatcher::start_with(root, RunnerConfig::default(), worker, lifetime, |_| {})
            .unwrap()
            .stop()
            .unwrap();
        assert!(slot.reserve().is_ok());
    }
}
