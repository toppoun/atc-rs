use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::RunnerConfig;
use crate::language::Language;
use crate::model::Contest;
use crate::safe_file::WatchedFileStamp;
use crate::tui::message::{
    Message, RunGeneration, RunKind, RunRequest, RunResults, RunTarget, RunWorkerCommand,
};
use crate::watcher::{
    self, WatchInterests, WorkspaceBatch, WorkspaceFileWatcher, WorkspaceRegistration,
};
use crate::workspace::batch::BatchWorkspace;
use crate::workspace::diagnosis::{RepairReason, diagnose_watch_contest};
use crate::workspace::update_cancellation::UpdateCancellation;
use crate::workspace::{self, ExplicitContestRoute, PhysicalDirectoryIdentity, WatchManifestStamp};

use super::attempt_executor::RunContext;
use super::watch_source::build_watched_sources;
use super::watch_worker::RunWorker;

const POLL: Duration = Duration::from_millis(20);
const MANIFEST_POLL: Duration = Duration::from_secs(1);
const RECONCILE_INTERVAL: Duration = Duration::from_secs(15);
const SOURCE_SLICE_TIME: Duration = Duration::from_millis(2);
const SOURCE_SLICE_CANDIDATES: usize = 24;
/// Upper bound on waiting for the notify backend to close the handles of a stopped watcher.
#[cfg(not(target_os = "macos"))]
const RELEASE_LIMIT: Duration = Duration::from_secs(5);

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
    pub(super) accepted: u64,
    pub(super) latest_save: Option<SaveReceipt>,
    latest_notification: Option<SaveReceipt>,
    pending_notification: Option<SaveReceipt>,
    pub(super) warning: Option<String>,
}

/// Save order is independent of attempt admission, cancellation and requeue.
#[derive(Clone)]
pub(super) struct SaveReceipt {
    pub(super) sequence: u64,
    pub(super) target: RunTarget,
    pub(super) language: Language,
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
    pub(super) fn accepted_sequence(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .accepted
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
            "accepted={}, latest save={}, latest notification={}, pending notification={}, warning={:?}",
            status.accepted,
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
    Settled(mpsc::Sender<io::Result<bool>>),
    #[cfg(test)]
    Recover(mpsc::Sender<io::Result<()>>),
}

impl WorkspaceWatcher {
    pub(super) fn start(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
    ) -> io::Result<Self> {
        Self::start_with(root, config, worker, |_| {})
    }

    /// `start` with a hook at each startup point of the initial reconciliation.
    #[cfg(test)]
    pub(super) fn start_with_startup_hook_for_test(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        hook: Box<StartupHook>,
    ) -> io::Result<Self> {
        Self::start_with(root, config, worker, move |index| {
            index.startup_hook = Some(hook);
        })
    }

    fn start_with(
        root: &Path,
        config: RunnerConfig,
        worker: Arc<RunWorker>,
        configure: impl FnOnce(&mut WatchIndex) + Send + 'static,
    ) -> io::Result<Self> {
        let root = std::path::absolute(root)?;
        let root_identity = workspace::contest_directory_identity(&root)?;
        let file_watcher = WorkspaceFileWatcher::new()?;
        let watcher_config = config.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(WatchStatus::default()));
        let (commands, inbox) = mpsc::sync_channel(8);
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
                configure(&mut index);
                let initial = index.initialize();
                #[cfg(test)]
                {
                    index.startup_hook = None;
                }
                let _ = ready.send(
                    initial
                        .as_ref()
                        .copied()
                        .map_err(|error| io::Error::new(error.kind(), error.to_string())),
                );
                let result = initial.and_then(|()| index.run(&inbox));
                let cleanup = index.retire_all();
                let released = index.release_registrations();
                result.and(cleanup).and(released)
            })?;
        let mut watcher = Self {
            stop,
            commands,
            handle: Some(handle),
            status,
            config: watcher_config,
        };
        if let Err(error) = started.recv().map_err(|_| closed())? {
            let _ = watcher.join();
            return Err(error);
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
    /// after its admission.
    #[cfg(test)]
    pub(super) fn notify_for_test(&self, source: &Path) -> io::Result<()> {
        let directory = watcher::watch_directory(source.parent().expect("source has a parent"))?;
        let observed = directory.join(source.file_name().expect("source has a name"));
        self.request(|reply| Command::SourceBatch(vec![observed], reply))
    }

    /// Waits until the native stream delivers and no registration or fingerprint work
    /// remains. Before this, a pass can admit a write ahead of its delayed notification.
    #[cfg(test)]
    pub(super) fn settle_native_for_test(&self, root: &Path) -> io::Result<()> {
        std::fs::write(root.join(watcher::PROBE_NAME_FOR_TEST), "probe")?;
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
    file_watcher: WorkspaceFileWatcher,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<WatchStatus>>,
    contests: BTreeMap<String, WatchedContest>,
    sources: BTreeMap<PathBuf, SourceEntry>,
    installed: BTreeMap<PathBuf, WorkspaceRegistration>,
    manifests: HashMap<PathBuf, Option<WatchManifestStamp>>,
    paused: HashSet<String>,
    /// Workspace Home: saves update the baselines and are never run or offered to a view.
    suspended: bool,
    /// Diagnostics of the latest reconciliation, republished with sample warnings.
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
    /// Sources indexed by the current reconciliation whose baseline is not taken yet.
    unstamped: Vec<PathBuf>,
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

struct SourcePass {
    after: Option<PathBuf>,
    through: PathBuf,
    through_epoch: u64,
}

#[derive(Clone, Copy)]
enum SourceEvent {
    Notification,
    Recovery,
}

struct WatchedContest {
    context: Arc<RunContext>,
    results: RunResults,
    epoch: u64,
    /// Registration does not read sample files. The contest-level sample check runs on
    /// first use of this generation and only a pass is cached. A new generation (Refresh,
    /// Migrate, manifest or route change) starts unverified, and so does every contest
    /// after a topology notification, which covers replacing or removing `tests`.
    samples_verified: Cell<bool>,
}

impl WatchedContest {
    /// `Ok(None)` admits the contest. `Ok(Some(_))` requires repair and `Err` means the
    /// check could not complete; neither may run.
    fn admit_samples(&self) -> io::Result<Option<RepairReason>> {
        if self.samples_verified.get() {
            return Ok(None);
        }
        let rejection = self.context.verify_watch_samples()?;
        self.samples_verified.set(rejection.is_none());
        Ok(rejection)
    }
}

struct SourceEntry {
    path: PathBuf,
    target: RunTarget,
    language: Language,
    epoch: u64,
    stamp: Option<WatchedFileStamp>,
    require_new_write: bool,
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
            unstamped: Vec::new(),
            #[cfg(test)]
            startup_hook: None,
            #[cfg(all(test, not(target_os = "macos")))]
            refused_registrations: HashSet::new(),
        }
    }

    fn initialize(&mut self) -> io::Result<()> {
        self.reconcile(None)?;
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
        // Each baseline was read after its directory registration returned, so a later write
        // reaches the inbox and runs as an ordinary notification after Ready. A write before
        // the baseline is part of the starting state, as before. A lost notification is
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
            if !self.has_recovery_work() && !self.topology_dirty && !self.is_stopping() {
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
        // One command per turn leaves time for ready notifications and for recovery
        // even with a continuously full command channel.
        if let Some(command) = command {
            self.handle(command);
        }
        if self.is_stopping() {
            return Ok(());
        }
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
        self.advance_recovery(SourceEvent::Recovery)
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
            #[cfg(test)]
            Command::Reconcile { rescan, reply } => {
                let result = self.reconcile(None);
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
                        (path, epoch)
                    })
                    .collect();
                let _ = reply.send(self.process(WorkspaceBatch {
                    paths,
                    reconcile: false,
                    rescan: false,
                    recover: false,
                    error: None,
                    peak_paths: 0,
                }));
            }
            #[cfg(test)]
            Command::Isolate(reply) => {
                self.file_watcher.drop_notifications();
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
            Command::Settled(reply) => {
                let _ = reply.send(Ok(self.file_watcher.probe_drained_for_test()
                    && !self.has_recovery_work()
                    && !self.topology_dirty));
            }
        }
    }

    fn attach(&mut self, destination: &Path, contest: &Contest) -> io::Result<Attached> {
        if self.suspended {
            // A callback received before this point is for a write made before the open,
            // whatever its fixed window, and is absorbed. A callback delivered later cannot
            // be told apart from a save made after the open and is admitted.
            if let Some(batch) = self.file_watcher.take_received() {
                self.process(batch)?;
            }
        }
        let registration = self.open(destination, contest).or_else(|_| {
            self.reconcile(None)?;
            self.open(destination, contest)
        })?;
        let resumed_through = self.suspended.then(|| {
            self.status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .accepted
        });
        self.suspended = false;
        Ok(Attached {
            registration,
            resumed_through,
        })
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
            contest.samples_verified.set(false);
        }
        for source in self.sources.values_mut() {
            if let Some(scope) = renewed.get(&source.epoch) {
                source.target = scope.target(&source.target.task_id);
            }
        }
        self.publish_status();
        Ok(())
    }

    fn open(&self, destination: &Path, contest: &Contest) -> io::Result<RunRegistration> {
        let watched = self.contests.get(&contest.contest_id).ok_or_else(|| {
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
        if let Some(reason) = watched.admit_samples()? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "contest data requires repair: {}: {}",
                    destination.display(),
                    reason.description()
                ),
            ));
        }
        Ok((watched.context.generation.clone(), watched.results.clone()))
    }

    fn process(&mut self, batch: WorkspaceBatch) -> io::Result<()> {
        self.status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .peak_paths = batch.peak_paths;
        // Refresh topology before applying saved paths. Their captured epoch must still match.
        let reconcile = batch.reconcile || batch.rescan || self.retry;
        if batch.reconcile || batch.rescan {
            // Topology notifications include replacing or removing a contest's `tests`
            // entry. Sample files inside it are not watched; check them again on next use.
            for contest in self.contests.values() {
                contest.samples_verified.set(false);
            }
        }
        if reconcile {
            self.reconcile(batch.error.as_deref())?;
        }
        let mut verified = HashMap::new();
        for (path, epoch) in batch.paths {
            self.source_event(&path, epoch, SourceEvent::Notification, &mut verified)?;
        }
        {
            let mut status = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(save) = status.pending_notification.take() {
                status.latest_notification = Some(save);
            }
        }
        // A new registration may have opened a fresh fixed window. Its recovery
        // marker will be delivered with that window's ordinary notifications.
        self.recovery_requested |=
            batch.recover || (reconcile && !self.file_watcher.recovery_pending());
        self.topology_dirty |= verified.values().any(|valid| !valid);
        Ok(())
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
        let notified = matches!(event, SourceEvent::Notification);
        let Some(source) = self
            .sources
            .get_mut(path)
            .filter(|source| source.epoch == epoch)
        else {
            return Ok(());
        };
        #[cfg(target_os = "macos")]
        if notified
            && !path
                .parent()
                .and_then(|parent| self.installed.get(parent))
                .is_some_and(|registration| registration.epoch == Some(epoch))
        {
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
        let stamp = match contest.context.source_stamp(&source.path) {
            Ok(stamp) => stamp,
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => None,
            Err(_) => {
                // A write/rename can still be in progress. Leave the old fingerprint so
                // another notification or reconciliation can recover the final state.
                self.retry = true;
                return Ok(());
            }
        };
        // FSEvents can repeat creation/data flags on a chmod. A ctime-only change with
        // the same fingerprint and mtime is not evidence of a save. Keep the baseline
        // so repeated notifications for that metadata state are ignored too.
        #[cfg(target_os = "macos")]
        if let (Some(current), Some(previous)) = (&stamp, &source.stamp)
            && current.metadata_only_change_from(previous)
        {
            return Ok(());
        }
        if self.suspended {
            // A later callback for this write, delivered after the next open, is then
            // deduplicated like a late notification of a recovered write.
            source.stamp = stamp;
            source.require_new_write = true;
            return Ok(());
        }
        if let (Some(current), Some(previous)) = (&stamp, &source.stamp)
            && (!notified || source.require_new_write)
            && current.same_write_as(previous)
        {
            return Ok(());
        }
        let fingerprint = stamp.as_ref().map(|stamp| &stamp.fingerprint);
        let previous_fingerprint = source.stamp.as_ref().map(|stamp| &stamp.fingerprint);
        if fingerprint.is_none() && previous_fingerprint.is_none() {
            return Ok(());
        }
        let unchanged = !notified && fingerprint == previous_fingerprint;
        if !unchanged
            && !*verified
                .entry(epoch)
                .or_insert_with(|| contest.context.revalidate().is_ok())
        {
            return Ok(());
        }
        if !unchanged {
            let rejection = match contest.admit_samples() {
                Ok(None) => None,
                Ok(Some(reason)) => Some(format!(
                    "{}: contest data requires repair ({}); saves are not run",
                    contest.context.destination().display(),
                    reason.description()
                )),
                Err(error) => {
                    // A replaced directory is retired by the next reconciliation.
                    self.retry = true;
                    Some(format!(
                        "{}: cannot verify samples ({error}); saves are not run",
                        contest.context.destination().display()
                    ))
                }
            };
            let id = source.target.scope.contest_id().to_owned();
            if let Some(warning) = rejection {
                // Same outcome as an unhealthy contest before deferral: the write becomes
                // the baseline and is never run, even after the samples are repaired.
                source.stamp = stamp;
                source.require_new_write = !notified;
                self.sample_warnings.insert(id, warning);
                self.publish_status();
                return Ok(());
            }
            if self.sample_warnings.remove(&id).is_some() {
                self.publish_status();
            }
        }
        let Some(source) = self
            .sources
            .get_mut(path)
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
        // A callback may have arrived while the file or ownership was being checked.
        // Once this check passes, later delivery of the same write is deduplicated.
        if self.stop.load(Ordering::Acquire) || self.worker.is_stopping() || pending_notification()
        {
            return Ok(());
        }
        if unchanged {
            source.require_new_write = false;
            source.stamp = stamp;
            return Ok(());
        }

        source.stamp = stamp;
        source.require_new_write = !notified;
        let generation = &contest.context.generation;
        let gate = generation.source_gate(&source.target.task_id);
        let sender = self.worker.sender();
        if source.stamp.is_some() {
            let revision = gate.select_source(source.language);
            let request = RunRequest {
                run_id: generation.next_run_id(),
                target: source.target.clone(),
                language: source.language,
                debug: source.language == Language::Cpp && contest.results.debug_enabled(),
                kind: RunKind::Samples,
            };
            contest.results.send(Message::WorkspaceSource {
                target: source.target.clone(),
                revision,
                source: Some((source.path.clone(), source.language)),
            })?;
            let mut status = self
                .status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            sender
                .send(RunWorkerCommand::Run(request))
                .map_err(|_| closed())?;
            status.accepted += 1;
            let origin = if notified {
                SaveOrigin::Notification
            } else {
                SaveOrigin::Reconciliation
            };
            let save = SaveReceipt {
                sequence: status.accepted,
                target: source.target.clone(),
                language: source.language,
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
        } else if let Some(revision) = gate.remove_source(source.language) {
            contest.results.send(Message::WorkspaceSource {
                target: source.target.clone(),
                revision,
                source: None,
            })?;
            sender
                .send(RunWorkerCommand::RetireUserInputRuns {
                    target: source.target.clone(),
                    before_source_revision: revision,
                })
                .map_err(|_| closed())?;
        }
        Ok(())
    }

    fn retire(&mut self, id: &str) -> io::Result<()> {
        self.retire_many(std::iter::once(id.to_owned()))
    }

    fn retire_many(&mut self, ids: impl IntoIterator<Item = String>) -> io::Result<()> {
        let mut epochs = HashSet::new();
        let mut scopes = HashSet::new();
        for id in ids {
            self.sample_warnings.remove(&id);
            if let Some(contest) = self.contests.remove(&id) {
                let _ = contest.results.send(Message::WorkspaceWatchInvalidated);
                epochs.insert(contest.epoch);
                scopes.insert(contest.context.generation.scope().clone());
            }
        }
        if scopes.is_empty() {
            return Ok(());
        }
        self.sources
            .retain(|_, source| !epochs.contains(&source.epoch));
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
    /// stopped watcher no longer blocks a rename. FSEvents holds no directory handles.
    fn release_registrations(self) -> io::Result<()> {
        #[cfg(not(target_os = "macos"))]
        {
            let directories = self.installed.into_keys().collect();
            self.file_watcher.close(directories, RELEASE_LIMIT)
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
        #[cfg(not(target_os = "macos"))]
        let previous_epoch = self.next_epoch;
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

        for (id, route) in routes {
            if self.is_stopping() {
                return Ok(());
            }
            let path = route.destination.clone();
            let observed = match watcher::watch_directory(&path) {
                Ok(path) => path,
                Err(error) => {
                    manifests.remove(&path);
                    diagnostics.report(format!("{}: {error}", path.display()));
                    continue;
                }
            };
            desired.insert(
                observed.clone(),
                WorkspaceRegistration::new(route.destination_identity().clone()),
            );
            interests.paths.insert(observed.join(".atc"), None);
            interests.paths.insert(observed.join("tests"), None);
            interests.contests.insert(observed.clone());
            // Windows blocks rename of a directory with an open handle to a descendant,
            // even with FILE_SHARE_DELETE. Poll metadata without watching .atc itself.
            manifests
                .entry(path.clone())
                .or_insert_with(|| workspace::watch_manifest_stamp(&path));
            if !self.contests.contains_key(&id)
                && let Err(error) = self.add_contest(&id, route, &observed)
            {
                diagnostics.report(format!("{}: {error}", path.display()));
            }
            #[cfg(target_os = "macos")]
            if let Some(contest) = self.contests.get(&id) {
                desired
                    .get_mut(&observed)
                    .expect("contest directory is desired")
                    .epoch = Some(contest.epoch);
            }
        }
        // FSEvents keeps the earlier order: baselines, then registrations whose deferred
        // recovery runs after Ready.
        #[cfg(target_os = "macos")]
        self.take_baselines();
        for (path, source) in &self.sources {
            interests.paths.insert(path.clone(), Some(source.epoch));
        }
        self.manifests = manifests;
        self.file_watcher.set_interests(interests);

        #[cfg(target_os = "macos")]
        self.file_watcher.replace_registrations(
            &mut self.installed,
            desired,
            &self.stop,
            |error| diagnostics.report_registration(error),
        )?;
        #[cfg(not(target_os = "macos"))]
        {
            // Interests are installed and each registration has issued its first read
            // before any new baseline is taken, so no write after registration is missed.
            let changed = self.update_registrations(desired, &mut diagnostics);
            #[cfg(test)]
            self.reach(StartupPoint::Registered);
            self.take_baselines();
            self.recovery_requested |= changed || previous_epoch != self.next_epoch;
        }
        #[cfg(test)]
        self.reach(StartupPoint::BaselineTaken);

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
        for source in sources {
            let Some(name) = source.path.file_name() else {
                continue;
            };
            let observed = observed.join(name);
            self.unstamped.push(observed.clone());
            self.sources.insert(
                observed,
                SourceEntry {
                    target: generation
                        .scope()
                        .target(&contest.problems[source.problem].task_id),
                    path: source.path,
                    language: source.language,
                    epoch,
                    stamp: None,
                    // A native event with the baseline's file stamp can be a delayed
                    // coalesced FSEvents notification from before this watch existed.
                    require_new_write: cfg!(target_os = "macos"),
                },
            );
        }
        self.contests.insert(
            id.to_owned(),
            WatchedContest {
                context,
                results,
                epoch,
                samples_verified: Cell::new(false),
            },
        );
        Ok(())
    }

    /// Reads the baseline of each source indexed by this reconciliation. Windows and Linux
    /// call this after the registrations; see `initialize`.
    fn take_baselines(&mut self) {
        for path in std::mem::take(&mut self.unstamped) {
            if self.is_stopping() {
                return;
            }
            let Some((source, context)) = self.sources.get(&path).and_then(|source| {
                let contest = self
                    .contests
                    .get(source.target.scope.contest_id())
                    .filter(|contest| contest.epoch == source.epoch)?;
                Some((source.path.clone(), contest.context.clone()))
            }) else {
                continue;
            };
            #[cfg(test)]
            self.reach(StartupPoint::Baseline(&path));
            let stamp = context.source_stamp(&source).unwrap_or(None);
            if let Some(entry) = self.sources.get_mut(&path) {
                entry.stamp = stamp;
            }
        }
    }

    #[cfg(test)]
    fn reach(&mut self, point: StartupPoint<'_>) {
        if let Some(hook) = self.startup_hook.as_mut() {
            hook(point, &self.file_watcher);
        }
    }

    fn publish_status(&self) {
        let mut diagnostics = self.diagnostics.clone();
        for warning in self.sample_warnings.values() {
            diagnostics.report(warning.clone());
        }
        let warning = diagnostics.summary();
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

    #[cfg(target_os = "macos")]
    fn report_registration(&mut self, message: String) {
        self.count += 1;
        self.first = Some(message);
    }

    fn summary(self) -> Option<String> {
        self.first
            .map(|first| format!("Workspace watch ({}): {first}", self.count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Problem, Sample};
    use crate::tui::app::{CaseVerdict, RunPhase, UserInputState, WatchApp};
    use std::fs;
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
        let watcher = WorkspaceWatcher::start(root, config, worker.clone()).unwrap();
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
        let mut index = WatchIndex::new(
            std::path::absolute(root).unwrap(),
            workspace::contest_directory_identity(root).unwrap(),
            RunnerConfig::default(),
            Arc::new(RunWorker::start_workspace().unwrap()),
            WorkspaceFileWatcher::new().unwrap(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(WatchStatus::default())),
        );
        index.initialize().unwrap();
        index.file_watcher.drop_notifications();
        index
    }

    fn step(index: &mut WatchIndex, command: Option<Command>) {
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
        let (generation, _) = index.open(&destination, &contest).unwrap();
        assert_eq!(index.sources.len(), 2);
        for (path, language, exists) in [
            (python, Language::Python, true),
            (destination.join("A.cpp"), Language::Cpp, false),
        ] {
            let item = &index.sources[&observed(&path)];
            assert_eq!(item.path, path);
            assert_eq!(item.target, generation.scope().target("abc483_a"));
            assert_eq!(item.language, language);
            assert_eq!(item.stamp.is_some(), exists);
        }
        index.reconcile(None).unwrap();
        assert!(index.manifests[&destination] == workspace::watch_manifest_stamp(&destination));
        assert_eq!(
            index.open(&destination, &contest).unwrap().0.scope(),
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

        let index = stepped_index(root);
        assert!(index.open(&root.join("abc483"), &healthy).is_ok());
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
    #[cfg(not(target_os = "macos"))]
    fn periodic_pass(index: &mut WatchIndex) {
        index.recovery_requested = true;
        while index.has_recovery_work() {
            index.advance_recovery(SourceEvent::Recovery).unwrap();
        }
    }

    #[cfg(not(target_os = "macos"))]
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
            entry.language == Language::Python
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
        let (old, old_results) = index.open(&destination, &refreshed).unwrap();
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
        index.file_watcher.drop_notifications();
        let (new, _) = index.open(&destination, &refreshed).unwrap();
        assert_ne!(old.scope(), new.scope());
        assert!(index.sources[&path].epoch > old_epoch);
        fs::write(&path, "pass\n").unwrap();
        index
            .process(WorkspaceBatch {
                paths: vec![(path, old_epoch)],
                reconcile: false,
                rescan: false,
                recover: false,
                error: None,
                peak_paths: 0,
            })
            .unwrap();
        finish_pass(&mut index);
        assert_eq!(saves.accepted_sequence(), 0);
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
        let (_, results) = index.open(&destination, &contest).unwrap();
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

    fn notify(index: &mut WatchIndex, path: &Path) {
        let observed = observed(path);
        let epoch = index.sources[&observed].epoch;
        index
            .process(WorkspaceBatch {
                paths: vec![(observed, epoch)],
                reconcile: false,
                rescan: false,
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
                recover: false,
                error: None,
                peak_paths: 0,
            })
            .unwrap();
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
        index.contests[id].samples_verified.get()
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

        let index = stepped_index(root);
        // Sample files are not read at registration. A linked tests entry still blocks it.
        assert!(index.contests.contains_key("abc483"));
        assert!(index.contests.contains_key("abc480"));
        assert!(!index.contests.contains_key("abc481"));
        assert!(warning(&index).contains("abc481"));
        assert!(!warning(&index).contains("abc480"));
        assert!(!verified(&index, "abc483") && !verified(&index, "abc480"));

        // Display attachment is a use of the contest: it applies the deferred check.
        assert!(index.open(&root.join("abc483"), &healthy).is_ok());
        assert!(verified(&index, "abc483"));
        let error = index.open(&root.join("abc480"), &broken).err().unwrap();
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
        let (old, _) = index.open(&destination, &contest).unwrap();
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
        assert!(!warning(&index).contains("abc480"));
        assert!(!verified(&index, "abc480"));
        let error = index.open(&destination, &contest).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("expected 2"));
        contest.problems[0].sample_count = 1;
        workspace::save_metadata(&destination, &contest).unwrap();
        index.reconcile(None).unwrap();
        let (new, _) = index.open(&destination, &contest).unwrap();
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
        let (generation, results) = index.open(&destination, &contest).unwrap();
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
        index.file_watcher.drop_notifications();
        // Display attachment: every sample of every problem passes the contest-level check.
        let (generation, results) = index.open(&destination, &contest).unwrap();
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
                    paths: vec![(observed, epoch)],
                    reconcile: false,
                    rescan: false,
                    recover: false,
                    error: None,
                    peak_paths: 0,
                })
                .unwrap();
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
        let python = ["python3", "python"]
            .into_iter()
            .find(|name| {
                ProcessCommand::new(name)
                    .arg("--version")
                    .output()
                    .is_ok_and(|output| output.status.success())
            })
            .expect("runner tests require Python");
        RunnerConfig {
            python: python.into(),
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
        assert_eq!(accepted.language, Language::Python);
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
            watcher
                .request(|reply| Command::SourceBatch(vec![path.clone()], reply))
                .unwrap();
            assert_eq!(watcher.status().accepted, 0);
        }
        fs::write(&path, "print(1)\n").unwrap();
        watcher.reconcile(true).unwrap();
        assert_eq!(
            wait_for(|| watcher.status().latest_save).origin,
            SaveOrigin::Reconciliation
        );
        watcher
            .request(|reply| Command::SourceBatch(vec![path.clone()], reply))
            .unwrap();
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
        watcher
            .request(|reply| Command::SourceBatch(vec![path], reply))
            .unwrap();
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
            .request(|reply| Command::SourceBatch(vec![observed(&first), observed(&last)], reply))
            .unwrap();
        assert_eq!(watcher.status().accepted, 2);
        let saves = watcher.saves();
        let displayed = saves.latest_after(0).0.unwrap();
        assert_eq!(displayed.sequence, 2);
        assert_eq!(displayed.target.scope.contest_id(), "abc480");
        assert_eq!(displayed.language, Language::Cpp);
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
        let (_, old_results) = index.open(&root.join("abc483"), &a).unwrap();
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
                .all(|contest| !contest.samples_verified.get())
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
}
