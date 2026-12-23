use notify::event::{MetadataKind, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod macos_workspace;

const DEBOUNCE_DURATION: Duration = Duration::from_millis(150);
const MAX_WORKSPACE_PATHS_PER_BATCH: usize = 4096;
/// Not a contest ID or a source, so the inbox ignores it apart from recording its delivery.
#[cfg(test)]
pub(crate) const PROBE_NAME_FOR_TEST: &str = ".atc-test-probe";

/// Shared backend for the Workspace path registrations. Callback storage contains one
/// entry per interested path. The backend never waits on an application channel.
pub(crate) struct WorkspaceFileWatcher {
    watcher: RecommendedWatcher,
    inbox: Arc<Mutex<WorkspaceInbox>>,
    lifetime: Arc<()>,
    #[cfg(not(target_os = "macos"))]
    backend_ended: mpsc::Receiver<()>,
    #[cfg(all(test, not(target_os = "macos")))]
    release_hook: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(all(test, target_os = "macos"))]
    failed_start: bool,
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) applied_batches: usize,
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) refused_fsevents_paths: std::collections::HashSet<PathBuf>,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceRegistration {
    pub(crate) identity: crate::workspace::PhysicalDirectoryIdentity,
    #[cfg(target_os = "macos")]
    pub(crate) epoch: Option<u64>,
    #[cfg(target_os = "macos")]
    anchor: bool,
}

impl WorkspaceRegistration {
    pub(crate) fn new(identity: crate::workspace::PhysicalDirectoryIdentity) -> Self {
        Self {
            identity,
            #[cfg(target_os = "macos")]
            epoch: None,
            #[cfg(target_os = "macos")]
            anchor: false,
        }
    }

    pub(crate) fn for_parent(identity: crate::workspace::PhysicalDirectoryIdentity) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            anchor: true,
            ..Self::new(identity)
        }
    }
}

#[derive(Default)]
pub(crate) struct WatchInterests {
    /// Backend spelling -> registration generation. Management paths have no generation.
    pub(crate) paths: HashMap<PathBuf, Option<u64>>,
    pub(crate) parents: std::collections::HashSet<PathBuf>,
    pub(crate) contests: std::collections::HashSet<PathBuf>,
    /// Registered contest directories whose sources are not indexed yet. A callback for any
    /// other file there is held until the contest is indexed (`index_sources`).
    pub(crate) pending: HashMap<PathBuf, crate::workspace::PhysicalDirectoryIdentity>,
}

#[derive(Default)]
struct WorkspaceInbox {
    interests: WatchInterests,
    deadline: Option<Instant>,
    paths: HashMap<PathBuf, ReadyNotification>,
    /// Callbacks in pending contest directories, with their arrival sequence.
    early: HashMap<PathBuf, HeldNotification>,
    sequence: u64,
    reconcile: bool,
    rescan: bool,
    /// Advanced at receipt, independent of the fixed window.
    sample_version: u64,
    recover: bool,
    error: Option<String>,
    peak_paths: usize,
    #[cfg(test)]
    probe_delivered: bool,
    #[cfg(test)]
    probe_path: Option<PathBuf>,
    #[cfg(test)]
    ignore_native: bool,
}

/// Callbacks for one indexed path, coalesced until the next batch.
#[derive(Clone, Copy)]
struct ReadyNotification {
    generation: u64,
    /// The arrival of the latest callback, which orders the batch.
    sequence: u64,
    /// The arrival of the first callback, see `NotifiedPath::detected_at`.
    detected_at: Instant,
}

pub(crate) struct HeldNotification {
    pub(crate) directory: crate::workspace::PhysicalDirectoryIdentity,
    sequence: u64,
    /// The arrival of the latest callback, which the fixed window is compared with.
    received: Instant,
    /// The arrival of the first callback, see `NotifiedPath::detected_at`.
    pub(crate) detected_at: Instant,
}

/// A path of a batch. `detected_at` is when the first of its coalesced callbacks arrived, so
/// whatever the user started after the watch noticed the save counts as later than the save.
#[derive(Debug, Clone)]
pub(crate) struct NotifiedPath {
    pub(crate) path: PathBuf,
    pub(crate) epoch: u64,
    pub(crate) detected_at: Instant,
}

#[cfg(test)]
impl PartialEq<(PathBuf, u64)> for NotifiedPath {
    fn eq(&self, (path, epoch): &(PathBuf, u64)) -> bool {
        self.path == *path && self.epoch == *epoch
    }
}

pub(crate) struct WorkspaceBatch {
    pub(crate) paths: Vec<NotifiedPath>,
    pub(crate) reconcile: bool,
    pub(crate) rescan: bool,
    #[cfg(test)]
    pub(crate) synthetic: bool,
    pub(crate) recover: bool,
    pub(crate) error: Option<String>,
    pub(crate) peak_paths: usize,
}

impl WorkspaceInbox {
    fn record(&mut self, result: notify::Result<Event>, now: Instant) {
        match result {
            Ok(event) => {
                #[cfg(test)]
                {
                    self.probe_delivered |= event.paths.iter().any(|path| {
                        self.probe_path.as_ref().map_or_else(
                            || path.ends_with(PROBE_NAME_FOR_TEST),
                            |probe| path == probe,
                        )
                    });
                }
                if event.need_rescan() {
                    self.rescan = true;
                    self.sample_version += 1;
                    self.deadline.get_or_insert(now + DEBOUNCE_DURATION);
                }
                if !is_path_change(event.kind) {
                    return;
                }
                #[cfg(target_os = "macos")]
                let watch_epoch = event.user_data();
                for path in event.paths {
                    let interest = self.interests.paths.get(&path).copied().or_else(|| {
                        let name = path.file_name()?.to_str()?;
                        let parent = path.parent()?;
                        ((is_topology_event(event.kind)
                            && self.interests.parents.contains(parent)
                            && crate::workspace::is_safe_atcoder_id(name))
                            || (self.interests.contests.contains(parent)
                                && crate::workspace::is_contest_staging_name(name)))
                        .then_some(None)
                    });
                    let Some(interest) = interest else {
                        self.record_early(path, event.kind, now);
                        continue;
                    };
                    #[cfg(target_os = "macos")]
                    if let Some(epoch) = interest
                        && watch_epoch != Some(epoch)
                    {
                        continue;
                    }
                    // FSEvents reports inode metadata separately from data changes. A generic
                    // modify or a write-time change can be the only signal of a write.
                    if interest.is_some()
                        && matches!(
                            event.kind,
                            EventKind::Modify(ModifyKind::Metadata(kind))
                                if kind != MetadataKind::WriteTime
                        )
                    {
                        continue;
                    }
                    self.deadline.get_or_insert(now + DEBOUNCE_DURATION);
                    if let Some(generation) = interest {
                        if self.paths.len() == MAX_WORKSPACE_PATHS_PER_BATCH
                            && !self.paths.contains_key(&path)
                        {
                            self.rescan = true;
                            self.sample_version += 1;
                            continue;
                        }
                        self.sequence += 1;
                        let sequence = self.sequence;
                        self.paths
                            .entry(path)
                            .and_modify(|ready| {
                                if ready.generation != generation {
                                    ready.detected_at = now;
                                }
                                ready.generation = generation;
                                ready.sequence = sequence;
                            })
                            .or_insert(ReadyNotification {
                                generation,
                                sequence,
                                detected_at: now,
                            });
                        self.peak_paths = self.peak_paths.max(self.paths.len());
                    } else {
                        self.reconcile = true;
                        self.sample_version += 1;
                    }
                }
            }
            Err(error) => {
                self.rescan = true;
                self.sample_version += 1;
                self.error.get_or_insert_with(|| error.to_string());
                self.deadline.get_or_insert(now + DEBOUNCE_DURATION);
            }
        }
    }

    /// A callback in a registered directory of a contest that is not indexed yet. It keeps
    /// its place in the arrival order and becomes an ordinary notification once the contest
    /// is indexed. Attribute-only changes are ignored like those of indexed sources.
    fn record_early(&mut self, path: PathBuf, kind: EventKind, now: Instant) {
        let Some(directory) = path
            .parent()
            .and_then(|parent| self.interests.pending.get(parent))
        else {
            return;
        };
        if matches!(kind, EventKind::Modify(ModifyKind::Metadata(kind)) if kind != MetadataKind::WriteTime)
        {
            return;
        }
        if self.early.len() == MAX_WORKSPACE_PATHS_PER_BATCH && !self.early.contains_key(&path) {
            // Like an overflowing batch: a lost callback before the baseline is not recovered.
            self.rescan = true;
            self.sample_version += 1;
            self.deadline.get_or_insert(now + DEBOUNCE_DURATION);
            return;
        }
        self.sequence += 1;
        let detected_at = self
            .early
            .get(&path)
            .filter(|held| held.directory == *directory)
            .map_or(now, |held| held.detected_at);
        self.early.insert(
            path,
            HeldNotification {
                directory: directory.clone(),
                sequence: self.sequence,
                received: now,
                detected_at,
            },
        );
    }

    fn take_ready(&mut self, now: Instant) -> Option<WorkspaceBatch> {
        let deadline = self.deadline?;
        if deadline > now {
            return None;
        }
        // Finish the held callbacks in this window before publishing its last save.
        // Also fence any older callback if indexed paths received after the deadline
        // joined the batch before we took the lock.
        let last = self.paths.values().map(|ready| ready.sequence).max();
        if self
            .early
            .values()
            .any(|held| held.received <= deadline || last.is_some_and(|last| held.sequence < last))
        {
            return None;
        }
        self.take_received()
    }

    /// Every callback received so far, ignoring the fixed window.
    fn take_received(&mut self) -> Option<WorkspaceBatch> {
        self.deadline.take()?;
        let mut ordered: Vec<_> = self.paths.drain().collect();
        ordered.sort_unstable_by_key(|(_, ready)| ready.sequence);
        Some(WorkspaceBatch {
            paths: ordered
                .into_iter()
                .map(|(path, ready)| NotifiedPath {
                    path,
                    epoch: ready.generation,
                    detected_at: ready.detected_at,
                })
                .collect(),
            reconcile: std::mem::take(&mut self.reconcile),
            rescan: std::mem::take(&mut self.rescan),
            #[cfg(test)]
            synthetic: false,
            recover: std::mem::take(&mut self.recover),
            error: self.error.take(),
            peak_paths: self.peak_paths,
        })
    }
}

impl WorkspaceFileWatcher {
    #[cfg(test)]
    pub(crate) fn new() -> io::Result<Self> {
        Self::new_tracked(Arc::new(()))
    }

    pub(crate) fn new_tracked(lifetime: Arc<()>) -> io::Result<Self> {
        let inbox = Arc::new(Mutex::new(WorkspaceInbox::default()));
        #[cfg(not(target_os = "macos"))]
        let (backend_alive, backend_ended) = mpsc::channel();
        let watcher = Self::backend(
            inbox.clone(),
            lifetime.clone(),
            #[cfg(not(target_os = "macos"))]
            Some(backend_alive),
            #[cfg(target_os = "macos")]
            None,
        )?;
        Ok(Self {
            watcher,
            inbox,
            lifetime,
            #[cfg(not(target_os = "macos"))]
            backend_ended,
            #[cfg(all(test, not(target_os = "macos")))]
            release_hook: None,
            #[cfg(all(test, target_os = "macos"))]
            failed_start: false,
            #[cfg(all(test, target_os = "macos"))]
            applied_batches: 0,
            #[cfg(all(test, target_os = "macos"))]
            refused_fsevents_paths: std::collections::HashSet::new(),
        })
    }

    pub(crate) fn lifetime(&self) -> Arc<()> {
        self.lifetime.clone()
    }

    fn backend(
        inbox: Arc<Mutex<WorkspaceInbox>>,
        lifetime: Arc<()>,
        alive: Option<mpsc::Sender<()>>,
    ) -> io::Result<RecommendedWatcher> {
        notify::recommended_watcher(move |result| {
            // Retained by the backend and outstanding callbacks, even past a timed-out
            // release or a panic of the Workspace thread.
            let _keep_alive = (&lifetime, &alive);
            let mut inbox = inbox
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            #[cfg(test)]
            if inbox.ignore_native {
                return;
            }
            inbox.record(result, Instant::now());
        })
        .map_err(io::Error::other)
    }

    pub(crate) fn set_interests(&self, interests: WatchInterests) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inbox.early.retain(|path, held| {
            path.parent()
                .and_then(|parent| interests.pending.get(parent))
                == Some(&held.directory)
        });
        inbox.interests = interests;
    }

    /// Installs the indexed sources of a pending contest directory. Held callbacks for those
    /// sources join the next batch with `epoch`, in their arrival order. A path that already
    /// waits in that batch keeps its last place and its first detection. Callbacks for other
    /// files there are dropped. One lock, so no callback falls between the two interests.
    pub(crate) fn index_sources(&self, directory: &Path, sources: &[(PathBuf, u64)]) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let registration = inbox.interests.pending.remove(directory);
        for (path, epoch) in sources {
            inbox.interests.paths.insert(path.clone(), Some(*epoch));
        }
        let held: Vec<_> = inbox
            .early
            .extract_if(|path, _| path.parent() == Some(directory))
            .collect();
        for (path, held) in held {
            if registration.as_ref() != Some(&held.directory) {
                continue;
            }
            let Some((_, epoch)) = sources.iter().find(|(source, _)| *source == path) else {
                continue;
            };
            if inbox.paths.len() == MAX_WORKSPACE_PATHS_PER_BATCH
                && !inbox.paths.contains_key(&path)
            {
                inbox.rescan = true;
                inbox.sample_version += 1;
            } else {
                let ready = inbox.paths.entry(path).or_insert(ReadyNotification {
                    generation: *epoch,
                    sequence: held.sequence,
                    detected_at: held.detected_at,
                });
                if ready.sequence < held.sequence {
                    ready.generation = *epoch;
                    ready.sequence = held.sequence;
                }
                ready.detected_at = ready.detected_at.min(held.detected_at);
                inbox.peak_paths = inbox.peak_paths.max(inbox.paths.len());
            }
            inbox
                .deadline
                .get_or_insert(Instant::now() + DEBOUNCE_DURATION);
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn index_fsevents_topology(&self, directory: &Path) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inbox.interests.paths.insert(directory.join(".atc"), None);
        inbox.interests.paths.insert(directory.join("tests"), None);
        inbox.interests.contests.insert(directory.to_owned());
    }

    /// Pending contest directories with held callbacks.
    pub(crate) fn notified_pending(&self) -> Vec<PathBuf> {
        let mut directories: Vec<_> = {
            let inbox = self
                .inbox
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut first = HashMap::<&Path, u64>::new();
            for (path, held) in &inbox.early {
                if let Some(parent) = path.parent() {
                    let sequence = first.entry(parent).or_insert(held.sequence);
                    *sequence = (*sequence).min(held.sequence);
                }
            }
            first
                .into_iter()
                .map(|(path, sequence)| (path.to_path_buf(), sequence))
                .collect()
        };
        directories.sort_unstable_by_key(|(_, sequence)| *sequence);
        directories.into_iter().map(|(path, _)| path).collect()
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn register(&mut self, directory: &Path) -> io::Result<()> {
        self.watcher
            .watch(directory, RecursiveMode::NonRecursive)
            .map_err(io::Error::other)
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn unregister(&mut self, directory: &Path) -> io::Result<()> {
        match self.watcher.unwatch(directory) {
            Ok(()) => Ok(()),
            Err(error) if matches!(error.kind, notify::ErrorKind::WatchNotFound) => Ok(()),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    pub(crate) fn take_ready(&self) -> Option<WorkspaceBatch> {
        self.take_ready_at(Instant::now())
    }

    pub(crate) fn take_ready_at(&self, now: Instant) -> Option<WorkspaceBatch> {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_ready(now)
    }

    /// Takes every callback received so far, including those whose fixed window has not
    /// ended. Callbacks recorded after this call form the next batch.
    #[cfg(test)]
    pub(crate) fn take_received(&self) -> Option<WorkspaceBatch> {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_received()
    }

    /// Takes the entire Home side of the resume boundary under the callback lock.
    pub(crate) fn take_before_resume(
        &self,
    ) -> (Option<WorkspaceBatch>, HashMap<PathBuf, HeldNotification>) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (inbox.take_received(), std::mem::take(&mut inbox.early))
    }

    pub(crate) fn sample_version(&self) -> u64 {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sample_version
    }

    /// The closure may update memory and send on channels. It must not do filesystem I/O.
    pub(crate) fn with_current_samples<T>(
        &self,
        version: u64,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        let inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (inbox.sample_version == version && !inbox.reconcile && !inbox.rescan).then(commit)
    }

    /// Attach can verify the state after a recorded topology callback that still has
    /// a fixed window. Saves wait for that window; attaching only checks the version.
    pub(crate) fn with_sample_version<T>(
        &self,
        version: u64,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        let inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (inbox.sample_version == version).then(commit)
    }

    #[cfg(test)]
    pub(crate) fn invalidate_samples_for_test(&self) {
        self.inbox.lock().unwrap().sample_version += 1;
    }

    /// Returns after the backend has processed every earlier `unregister`, which closes its
    /// directory handle if `CancelIo` succeeds. ReadDirectoryChangesW handles block renaming
    /// an ancestor directory, and notify 8 neither acknowledges `unwatch` nor waits for
    /// `Drop`. Its server thread applies requests in order, so the reply to a later request
    /// is the barrier.
    ///
    /// The reply itself says only that the requests were processed. If `CancelIo` fails,
    /// notify 8.2.2 keeps that handle open, logs it and still replies without an error.
    #[cfg(windows)]
    pub(crate) fn confirm_released(&mut self) -> io::Result<()> {
        self.watcher
            .configure(notify::Config::default())
            .map(|_| ())
            .map_err(io::Error::other)
    }

    /// inotify removes a watch synchronously and its watches do not block renames.
    #[cfg(not(any(windows, target_os = "macos")))]
    pub(crate) fn confirm_released(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Unregisters `directories`, waits for `confirm_released` and drops the backend. The
    /// notify server waits for each cancelled read without a limit, so this runs on its own
    /// thread and reports an error if it has not finished in `limit`. The helper and backend
    /// retain the Workspace slot until they relinquish ownership.
    ///
    /// After a failed `CancelIo` (see `confirm_released`) the read keeps the handler, so this
    /// times out, unless the read completes later: then it returns `Ok` with that handle open.
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn close(mut self, directories: Vec<PathBuf>, limit: Duration) -> io::Result<()> {
        let (done, finished) = mpsc::channel();
        let helper = std::thread::Builder::new()
            .name("atc-watch-release".into())
            .spawn(move || {
                #[cfg(test)]
                if let Some(hook) = self.release_hook.take() {
                    hook();
                }
                let mut result = Ok(());
                for directory in &directories {
                    if let Err(error) = self.unregister(directory) {
                        result = result.and(Err(error));
                    }
                }
                let result = result.and_then(|()| self.confirm_released());
                drop(self.watcher);
                // notify's Drop can request shutdown without joining its internal thread.
                // Wait for it and outstanding callbacks to drop the handler.
                let _ = self.backend_ended.recv();
                let _ = done.send(result);
            })?;
        match finished.recv_timeout(limit) {
            Ok(result) => {
                helper
                    .join()
                    .map_err(|_| io::Error::other("Workspace watch release thread panicked"))?;
                result
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Workspace watch directory handles were not confirmed closed",
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
                "Workspace watch release thread ended without a result",
            )),
        }
    }

    #[cfg(all(test, not(target_os = "macos")))]
    pub(crate) fn hold_release_for_test(&mut self, hook: impl FnOnce() + Send + 'static) {
        self.release_hook = Some(Box::new(hook));
    }

    pub(crate) fn has_pending_source(&self, path: &Path, epoch: u64) -> bool {
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paths
            .get(path)
            .is_some_and(|ready| ready.generation == epoch)
    }

    pub(crate) fn recovery_pending(&self) -> bool {
        #[cfg(not(target_os = "macos"))]
        return false;
        #[cfg(target_os = "macos")]
        self.inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recover
    }

    #[cfg(test)]
    pub(crate) fn isolate_callbacks_for_test(&self) {
        self.inbox.lock().unwrap().ignore_native = true;
    }

    #[cfg(test)]
    pub(crate) fn record_callback_for_test(&self, event: Event, at: Instant) {
        self.inbox.lock().unwrap().record(Ok(event), at);
    }

    #[cfg(test)]
    pub(crate) fn drop_notifications(&self) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *inbox = WorkspaceInbox {
            sample_version: inbox.sample_version,
            ignore_native: inbox.ignore_native,
            ..WorkspaceInbox::default()
        };
    }

    /// Waits until a callback for `path` is held for the next batch, or until its contest
    /// is indexed.
    #[cfg(all(test, not(target_os = "macos")))]
    pub(crate) fn wait_received_for_test(&self, path: &Path) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !{
            let inbox = self
                .inbox
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inbox.paths.contains_key(path) || inbox.early.contains_key(path)
        } {
            assert!(
                Instant::now() < deadline,
                "no notification for {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the probe's callback arrived.
    #[cfg(test)]
    pub(crate) fn wait_probe_for_test(&self) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .probe_delivered
        {
            assert!(Instant::now() < deadline, "probe was not delivered");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Loses the callbacks received so far, like a backend overflow, but keeps the
    /// interests so that later callbacks are still delivered.
    #[cfg(all(test, not(target_os = "macos")))]
    pub(crate) fn lose_received_for_test(&self) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inbox.paths.clear();
        inbox.early.clear();
        inbox.deadline = None;
        inbox.reconcile = false;
        inbox.rescan = false;
        inbox.recover = false;
        inbox.probe_delivered = false;
    }

    #[cfg(test)]
    pub(crate) fn set_probe_for_test(&self, path: PathBuf) {
        let mut inbox = self.inbox.lock().unwrap();
        inbox.probe_path = Some(path);
        inbox.probe_delivered = false;
    }

    /// The probe's callback arrived and no batch is waiting. A stream delivers in event
    /// order, so callbacks for earlier writes have arrived and been drained as well.
    #[cfg(test)]
    pub(crate) fn probe_drained_for_test(&self) -> bool {
        let inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inbox.probe_delivered && inbox.deadline.is_none()
    }

    #[cfg(test)]
    pub(crate) fn record_source_for_test(&self, path: &Path, epoch: u64, now: Instant) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Install the interest for this callback if the test cleared native delivery.
        let existing = inbox
            .interests
            .paths
            .insert(path.to_path_buf(), Some(epoch));
        assert!(existing.is_none() || existing == Some(Some(epoch)));
        let event = Event::new(EventKind::Modify(ModifyKind::Any)).add_path(path.to_path_buf());
        #[cfg(target_os = "macos")]
        let event = event.set_user_data(epoch);
        inbox.record(Ok(event), now);
        if existing.is_none() {
            inbox.interests.paths.remove(path);
        }
    }
}

fn is_path_change(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    )
}

fn is_topology_event(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(notify::event::ModifyKind::Name(_))
    )
}

/// A callback and its arrival.
type Received = (Instant, notify::Result<Event>);

/// A changed path. `detected_at` is when the first of its coalesced callbacks arrived.
#[derive(Debug, Clone)]
pub(crate) struct DetectedPath {
    pub(crate) path: PathBuf,
    pub(crate) detected_at: Instant,
}

#[cfg(test)]
impl PartialEq<PathBuf> for DetectedPath {
    fn eq(&self, path: &PathBuf) -> bool {
        self.path == *path
    }
}

pub struct FileWatcher {
    _watcher: RecommendedWatcher,
    rx: mpsc::Receiver<Received>,
    path_mapper: EventPathMapper,
}

impl FileWatcher {
    pub fn new(directory: &Path) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();

        let mut watcher = notify::recommended_watcher(move |result| {
            let _ = tx.send((Instant::now(), result));
        })
        .map_err(io::Error::other)?;

        let watch_directory = watch_directory(directory)?;
        watcher
            .watch(&watch_directory, RecursiveMode::NonRecursive)
            .map_err(io::Error::other)?;

        Ok(Self {
            _watcher: watcher,
            rx,
            path_mapper: EventPathMapper::new(watch_directory, directory.to_path_buf()),
        })
    }

    pub fn next_batch(&self) -> io::Result<Vec<PathBuf>> {
        receive_next_batch(&self.rx, DEBOUNCE_DURATION, &self.path_mapper)
    }

    pub(crate) fn next_batch_timeout_with_cancel(
        &self,
        timeout: Duration,
        is_cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Option<Vec<DetectedPath>>> {
        receive_next_batch_timeout_with_cancel(
            &self.rx,
            DEBOUNCE_DURATION,
            timeout,
            is_cancelled,
            &self.path_mapper,
        )
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn watch_directory(directory: &Path) -> io::Result<PathBuf> {
    directory.canonicalize()
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn watch_directory(directory: &Path) -> io::Result<PathBuf> {
    Ok(directory.to_path_buf())
}

struct EventPathMapper {
    observed_root: PathBuf,
    reported_root: PathBuf,
}

impl EventPathMapper {
    fn new(observed_root: PathBuf, reported_root: PathBuf) -> Self {
        Self {
            observed_root,
            reported_root,
        }
    }

    fn map(&self, path: PathBuf) -> PathBuf {
        if self.observed_root == self.reported_root {
            return path;
        }
        match path.strip_prefix(&self.observed_root) {
            Ok(suffix) => self.reported_root.join(suffix),
            Err(_) => path,
        }
    }
}

fn receive_next_batch(
    rx: &mpsc::Receiver<Received>,
    debounce_duration: Duration,
    path_mapper: &EventPathMapper,
) -> io::Result<Vec<PathBuf>> {
    loop {
        let first = rx.recv().map_err(|_| {
            io::Error::new(io::ErrorKind::BrokenPipe, "filesystem watcher disconnected")
        })?;

        let pending = collect_batch_ordered(rx, first, debounce_duration, None, path_mapper)?;

        if !pending.is_empty() {
            let mut paths: Vec<_> = pending.into_iter().map(|changed| changed.path).collect();
            paths.sort();
            return Ok(paths);
        }
    }
}

#[cfg(test)]
fn receive_next_batch_timeout(
    rx: &mpsc::Receiver<Received>,
    debounce_duration: Duration,
    timeout: Duration,
    path_mapper: &EventPathMapper,
) -> io::Result<Option<Vec<DetectedPath>>> {
    let first = match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "filesystem watcher disconnected",
            ));
        }
    };

    let paths = collect_batch_ordered(
        rx,
        first,
        debounce_duration,
        Some(Instant::now() + debounce_duration),
        path_mapper,
    )?;
    Ok(Some(paths))
}

fn receive_next_batch_timeout_with_cancel(
    rx: &mpsc::Receiver<Received>,
    debounce_duration: Duration,
    timeout: Duration,
    is_cancelled: &dyn Fn() -> bool,
    path_mapper: &EventPathMapper,
) -> io::Result<Option<Vec<DetectedPath>>> {
    if is_cancelled() {
        return Ok(None);
    }

    let first = match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "filesystem watcher disconnected",
            ));
        }
    };

    let mut pending = Vec::new();
    collect_result_ordered(first, &mut pending, path_mapper)?;

    let deadline = Instant::now() + debounce_duration;
    let cancel_poll_interval = if timeout.is_zero() {
        debounce_duration
    } else {
        timeout.min(debounce_duration)
    };

    loop {
        if is_cancelled() {
            return Ok(None);
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Some(pending));
        }

        match rx.recv_timeout(remaining.min(cancel_poll_interval)) {
            Ok(result) => collect_result_ordered(result, &mut pending, path_mapper)?,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "filesystem watcher disconnected",
                ));
            }
        }
    }
}

fn collect_batch_ordered(
    rx: &mpsc::Receiver<Received>,
    first: Received,
    debounce_duration: Duration,
    deadline: Option<Instant>,
    path_mapper: &EventPathMapper,
) -> io::Result<Vec<DetectedPath>> {
    let mut pending = Vec::new();
    collect_result_ordered(first, &mut pending, path_mapper)?;

    loop {
        let wait = deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(debounce_duration)
            .min(debounce_duration);
        if wait.is_zero() {
            break;
        }

        match rx.recv_timeout(wait) {
            Ok(result) => collect_result_ordered(result, &mut pending, path_mapper)?,
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "filesystem watcher disconnected",
                ));
            }
        }
    }

    Ok(pending)
}

fn collect_result_ordered(
    (received, result): Received,
    pending: &mut Vec<DetectedPath>,
    path_mapper: &EventPathMapper,
) -> io::Result<()> {
    let event = result.map_err(io::Error::other)?;

    if !is_path_change(event.kind) {
        return Ok(());
    }

    for path in event.paths {
        let path = path_mapper.map(path);
        // The last callback orders the path; the first one dates it.
        let detected_at = pending
            .iter()
            .position(|existing| existing.path == path)
            .map_or(received, |position| pending.remove(position).detected_at);
        pending.push(DetectedPath { path, detected_at });
    }

    Ok(())
}

#[cfg(test)]
fn collect_result(result: notify::Result<Event>, pending: &mut HashSet<PathBuf>) -> io::Result<()> {
    let event = result.map_err(io::Error::other)?;

    if !matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    ) {
        return Ok(());
    }

    pending.extend(event.paths);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};
    use std::cell::Cell;

    fn event(kind: EventKind, path: &Path) -> notify::Result<Event> {
        Ok(Event::new(kind).add_path(path.to_path_buf()))
    }

    fn received(kind: EventKind, path: &Path) -> Received {
        (Instant::now(), event(kind, path))
    }

    fn source_event(kind: EventKind, path: &Path, _epoch: u64) -> notify::Result<Event> {
        let event = Event::new(kind).add_path(path.to_path_buf());
        #[cfg(target_os = "macos")]
        let event = event.set_user_data(_epoch);
        Ok(event)
    }

    fn identity_mapper() -> EventPathMapper {
        EventPathMapper::new(PathBuf::new(), PathBuf::new())
    }

    #[test]
    fn workspace_batches_keep_last_occurrence_order_and_bound_memory_on_overflow() {
        use notify::event::Flag;
        let start = Instant::now();
        let mut inbox = WorkspaceInbox::default();
        let files: Vec<_> = (0..=MAX_WORKSPACE_PATHS_PER_BATCH)
            .map(|index| PathBuf::from(format!("workspace/abc{index}/A.py")))
            .collect();
        for path in &files {
            inbox.interests.paths.insert(path.clone(), Some(7));
        }
        for path in &files {
            inbox.record(
                source_event(EventKind::Modify(ModifyKind::Any), path, 7),
                start,
            );
        }
        inbox.record(
            source_event(EventKind::Modify(ModifyKind::Any), &files[0], 7),
            start + Duration::from_millis(149),
        );
        inbox.record(
            Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)),
            start,
        );
        assert!(
            inbox
                .take_ready(start + Duration::from_millis(149))
                .is_none()
        );
        let batch = inbox.take_ready(start + DEBOUNCE_DURATION).unwrap();
        assert_eq!(batch.paths.len(), MAX_WORKSPACE_PATHS_PER_BATCH);
        assert_eq!(batch.peak_paths, MAX_WORKSPACE_PATHS_PER_BATCH);
        assert_eq!(batch.paths.first().unwrap(), &(files[1].clone(), 7));
        assert_eq!(batch.paths.last().unwrap(), &(files[0].clone(), 7));
        assert!(batch.rescan);
        assert_eq!(
            inbox.sample_version, 2,
            "overflow and rescan invalidate samples"
        );
    }

    #[test]
    fn workspace_callbacks_invalidate_samples_before_the_window_is_taken() {
        let start = Instant::now();
        let mut inbox = WorkspaceInbox::default();
        let source = Path::new("workspace/abc123/A.py");
        let marker = Path::new("workspace/.atc-workspace.toml");
        inbox.interests.paths.insert(source.into(), Some(1));
        inbox.interests.paths.insert(marker.into(), None);
        let modify = EventKind::Modify(ModifyKind::Any);
        inbox.record(source_event(modify, source, 1), start);
        inbox.take_received().unwrap();
        assert_eq!(inbox.sample_version, 0);
        inbox.record(source_event(modify, marker, 0), start);
        inbox.record(
            source_event(modify, marker, 0),
            start + Duration::from_millis(5),
        );
        inbox.record(
            source_event(modify, source, 1),
            start + Duration::from_millis(9),
        );
        assert_eq!(inbox.sample_version, 2);
        assert!(inbox.take_received().unwrap().reconcile);
        inbox.record(source_event(modify, source, 1), start);
        inbox.take_received().unwrap();
        assert_eq!(inbox.sample_version, 2);
    }

    #[test]
    fn workspace_ignores_source_attributes_but_keeps_writes_and_management_events() {
        use notify::event::{DataChange, Flag};
        let mut inbox = WorkspaceInbox::default();
        let start = Instant::now();
        let source = Path::new("workspace/abc123/A.py");
        let other = Path::new("workspace/abc124/A.py");
        let marker = Path::new("workspace/.atc-workspace.toml");
        inbox.interests.paths.insert(source.into(), Some(1));
        inbox.interests.paths.insert(other.into(), Some(2));
        inbox.interests.paths.insert(marker.into(), None);
        let metadata = EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any));
        let data = EventKind::Modify(ModifyKind::Data(DataChange::Content));
        inbox.record(source_event(metadata, source, 1), start);
        inbox.record(
            source_event(
                EventKind::Modify(ModifyKind::Metadata(MetadataKind::Permissions)),
                source,
                1,
            ),
            start,
        );
        assert!(inbox.take_ready(start + DEBOUNCE_DURATION).is_none());

        inbox.record(source_event(metadata, source, 1), start);
        inbox.record(source_event(data, source, 1), start);
        inbox.record(
            source_event(EventKind::Modify(ModifyKind::Any), other, 2),
            start,
        );
        inbox.record(source_event(metadata, source, 1), start);
        inbox.record(event(metadata, marker), start);
        inbox.record(
            Ok(Event::new(metadata)
                .add_path(source.into())
                .set_flag(Flag::Rescan)),
            start,
        );
        let batch = inbox.take_ready(start + DEBOUNCE_DURATION).unwrap();
        assert_eq!(batch.paths, [(source.into(), 1), (other.into(), 2)]);
        assert!(batch.reconcile);
        assert!(batch.rescan);

        let start = start + DEBOUNCE_DURATION;
        let write_time = EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime));
        inbox.record(source_event(write_time, source, 1), start);
        let batch = inbox.take_ready(start + DEBOUNCE_DURATION).unwrap();
        assert_eq!(batch.paths, [(source.into(), 1)]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn workspace_drops_old_registration_epochs_but_preserves_rescan() {
        use notify::event::Flag;
        let source = Path::new("/workspace/abc123/A.py");
        let mut inbox = WorkspaceInbox::default();
        inbox.interests.paths.insert(source.into(), Some(2));
        let now = Instant::now();
        inbox.record(
            source_event(EventKind::Modify(ModifyKind::Any), source, 1),
            now,
        );
        assert!(inbox.take_ready(now + DEBOUNCE_DURATION).is_none());
        inbox.record(
            Ok(Event::new(EventKind::Other)
                .add_path("/".into())
                .set_flag(Flag::Rescan)),
            now,
        );
        inbox.record(
            source_event(EventKind::Modify(ModifyKind::Any), source, 2),
            now,
        );
        let batch = inbox.take_ready(now + DEBOUNCE_DURATION).unwrap();
        assert_eq!(batch.paths, [(source.into(), 2)]);
        assert!(batch.rescan);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn workspace_backend_keeps_healthy_registration_when_another_registration_fails() {
        let directory = tempfile::tempdir().unwrap();
        let root = watch_directory(directory.path()).unwrap();
        let file = root.join("A.py");
        let mut watcher = WorkspaceFileWatcher::new().unwrap();
        let mut interests = WatchInterests::default();
        interests.paths.insert(file.clone(), Some(1));
        watcher.set_interests(interests);
        watcher.register(&root).unwrap();
        assert!(watcher.register(&root.join("missing")).is_err());
        std::fs::write(&file, "pass\n").unwrap();
        let timeout = Instant::now() + Duration::from_secs(4);
        let batch = loop {
            if let Some(batch) = watcher.take_ready() {
                break batch;
            }
            assert!(
                Instant::now() < timeout,
                "healthy directory lost its watcher"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(batch.paths, [(file, 1)]);
        watcher.unregister(&root).unwrap();
    }

    #[test]
    fn maps_observed_backend_root_back_to_reported_root() {
        let mapper = EventPathMapper::new(
            PathBuf::from("/private/var/folders/workspace"),
            PathBuf::from("/var/folders/workspace"),
        );
        let source = PathBuf::from("/private/var/folders/workspace/A.py");
        let unrelated = PathBuf::from("/private/var/other/A.py");
        let mut pending = Vec::new();

        collect_result_ordered(
            received(EventKind::Modify(ModifyKind::Any), &source),
            &mut pending,
            &mapper,
        )
        .unwrap();
        collect_result_ordered(
            received(EventKind::Modify(ModifyKind::Any), &unrelated),
            &mut pending,
            &mapper,
        )
        .unwrap();

        assert_eq!(
            pending,
            [PathBuf::from("/var/folders/workspace/A.py"), unrelated]
        );
    }

    #[test]
    fn collects_create_modify_and_remove_but_ignores_access() {
        let mut pending = HashSet::new();
        let created = PathBuf::from("created.cpp");
        let modified = PathBuf::from("modified.cpp");
        let removed = PathBuf::from("removed.cpp");
        let accessed = PathBuf::from("accessed.cpp");

        collect_result(
            event(EventKind::Create(CreateKind::Any), &created),
            &mut pending,
        )
        .unwrap();
        collect_result(
            event(EventKind::Modify(ModifyKind::Any), &modified),
            &mut pending,
        )
        .unwrap();
        collect_result(
            event(EventKind::Remove(RemoveKind::Any), &removed),
            &mut pending,
        )
        .unwrap();
        collect_result(
            event(EventKind::Access(AccessKind::Any), &accessed),
            &mut pending,
        )
        .unwrap();

        assert_eq!(pending.len(), 3);
        assert!(pending.contains(&created));
        assert!(pending.contains(&modified));
        assert!(pending.contains(&removed));
        assert!(!pending.contains(&accessed));
    }

    #[test]
    fn collects_the_same_path_only_once_per_batch() {
        let mut pending = HashSet::new();
        let path = PathBuf::from("A.cpp");

        collect_result(
            event(EventKind::Create(CreateKind::Any), &path),
            &mut pending,
        )
        .unwrap();
        collect_result(
            event(EventKind::Modify(ModifyKind::Any), &path),
            &mut pending,
        )
        .unwrap();
        collect_result(
            event(EventKind::Remove(RemoveKind::Any), &path),
            &mut pending,
        )
        .unwrap();

        assert_eq!(pending, HashSet::from([path]));
    }

    #[test]
    fn debounce_returns_a_sorted_deduplicated_batch_and_skips_access_events() {
        let (tx, rx) = mpsc::channel();
        let a = PathBuf::from("A.cpp");
        let b = PathBuf::from("B.py");

        tx.send(received(EventKind::Access(AccessKind::Any), &a))
            .unwrap();
        tx.send(received(EventKind::Modify(ModifyKind::Any), &b))
            .unwrap();
        tx.send(received(EventKind::Create(CreateKind::Any), &a))
            .unwrap();
        tx.send(received(EventKind::Modify(ModifyKind::Any), &b))
            .unwrap();

        let batch = receive_next_batch(&rx, Duration::from_millis(1), &identity_mapper()).unwrap();

        assert_eq!(batch, [a, b]);
    }

    #[test]
    fn disconnected_watcher_is_a_broken_pipe_error() {
        let (tx, rx) = mpsc::channel::<Received>();
        drop(tx);

        let error =
            receive_next_batch(&rx, Duration::from_millis(1), &identity_mapper()).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn timeout_wait_returns_none_without_an_event() {
        let (_tx, rx) = mpsc::channel::<Received>();

        let batch = receive_next_batch_timeout(
            &rx,
            Duration::from_millis(1),
            Duration::ZERO,
            &identity_mapper(),
        )
        .unwrap();

        assert!(batch.is_none());
    }

    #[test]
    fn cancellation_interrupts_an_active_debounce_without_returning_a_partial_batch() {
        let (tx, rx) = mpsc::channel();
        tx.send(received(
            EventKind::Modify(ModifyKind::Any),
            Path::new("A.cpp"),
        ))
        .unwrap();
        let checks = Cell::new(0);

        let batch = receive_next_batch_timeout_with_cancel(
            &rx,
            Duration::from_secs(1),
            Duration::from_millis(20),
            &|| {
                let next = checks.get() + 1;
                checks.set(next);
                next >= 2
            },
            &identity_mapper(),
        )
        .unwrap();

        assert!(batch.is_none());
        assert_eq!(checks.get(), 2);
    }

    #[test]
    fn timeout_wait_preserves_the_order_of_each_paths_last_event() {
        let (tx, rx) = mpsc::channel();
        let a = PathBuf::from("A.cpp");
        let b = PathBuf::from("B.py");
        tx.send(received(EventKind::Modify(ModifyKind::Any), &b))
            .unwrap();
        tx.send(received(EventKind::Create(CreateKind::Any), &a))
            .unwrap();
        tx.send(received(EventKind::Modify(ModifyKind::Any), &b))
            .unwrap();

        let batch = receive_next_batch_timeout(
            &rx,
            Duration::from_millis(1),
            Duration::ZERO,
            &identity_mapper(),
        )
        .unwrap()
        .unwrap();

        assert_eq!(batch, [a, b]);
    }

    #[test]
    fn a_coalesced_path_keeps_its_last_place_and_its_first_detection() {
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let modify = EventKind::Modify(ModifyKind::Any);
        for (ms, file) in [(1, "B.py"), (2, "A.cpp"), (3, "B.py")] {
            tx.send((at(ms), event(modify, Path::new(file)))).unwrap();
        }
        let batch = receive_next_batch_timeout_with_cancel(
            &rx,
            Duration::from_millis(1),
            Duration::ZERO,
            &|| false,
            &identity_mapper(),
        )
        .unwrap()
        .unwrap();
        let batch: Vec<_> = batch
            .into_iter()
            .map(|changed| (changed.path, changed.detected_at))
            .collect();
        assert_eq!(batch, [("A.cpp".into(), at(2)), ("B.py".into(), at(1))]);
    }

    #[test]
    fn workspace_batches_date_a_save_by_its_first_callback() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let modify = EventKind::Modify(ModifyKind::Any);
        let taken = |inbox: &mut WorkspaceInbox| -> Vec<_> {
            let batch = inbox.take_received().unwrap();
            batch
                .paths
                .into_iter()
                .map(|changed| (changed.path, changed.epoch, changed.detected_at))
                .collect()
        };
        let (a, b) = (PathBuf::from("abc1/A.py"), PathBuf::from("abc1/B.py"));
        let mut inbox = WorkspaceInbox::default();
        inbox.interests.paths.insert(a.clone(), Some(1));
        inbox.interests.paths.insert(b.clone(), Some(1));
        for (ms, path) in [(0, &b), (1, &a), (2, &b)] {
            inbox.record(source_event(modify, path, 1), at(ms));
        }
        assert_eq!(
            taken(&mut inbox),
            [(a.clone(), 1, at(1)), (b.clone(), 1, at(0))]
        );
        // The next batch starts again, and so does a new registration of the same path.
        inbox.record(source_event(modify, &a, 1), at(5));
        inbox.interests.paths.insert(a.clone(), Some(2));
        inbox.record(source_event(modify, &a, 2), at(6));
        assert_eq!(taken(&mut inbox), [(a, 2, at(6))]);
    }

    #[test]
    fn held_callbacks_join_the_batch_with_their_first_detection() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path();
        let source = directory.join("A.py");
        let other = directory.join("B.py");
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let modify = Event::new(EventKind::Modify(ModifyKind::Any));
        let watcher = WorkspaceFileWatcher::new().unwrap();
        watcher.isolate_callbacks_for_test();
        let mut interests = WatchInterests::default();
        interests.pending.insert(
            directory.to_owned(),
            crate::workspace::contest_directory_identity(directory).unwrap(),
        );
        watcher.set_interests(interests);
        for (ms, path) in [(0, &source), (1, &other), (2, &source)] {
            watcher.record_callback_for_test(modify.clone().add_path(path.clone()), at(ms));
        }
        // Another callback of `other` already waits in the batch when the contest is indexed.
        watcher.record_source_for_test(&other, 3, at(3));
        watcher.index_sources(directory, &[(source.clone(), 3), (other.clone(), 3)]);
        let batch: Vec<_> = watcher
            .take_received()
            .unwrap()
            .paths
            .into_iter()
            .map(|changed| (changed.path, changed.epoch, changed.detected_at))
            .collect();
        assert_eq!(batch, [(source, 3, at(0)), (other, 3, at(1))]);
    }

    /// The directory for `watch_end_helper`, which does nothing without it.
    #[cfg(windows)]
    const WATCH_END_DIRECTORY: &str = "ATC_TEST_WATCH_END_DIRECTORY";
    #[cfg(windows)]
    const WATCH_END_REPORT: &str = "watch-end: ";

    /// Windows: a watch can end while a save is being reported. notify 8.2.0 then started
    /// another read on the handle it had just closed. If another thread got the same value
    /// for a directory it listed, both waited until something changed in that directory.
    /// The order is left to chance, so the child ends many watches under saves and listings,
    /// and a pass does not prove the absence of the race.
    ///
    /// Blocked threads cannot be joined, so they live in a child process. This side only
    /// reads its reports, ends it if they stop, and then removes the directory.
    #[cfg(windows)]
    #[test]
    #[ignore = "repeats a race for several seconds; run by hand after changing notify or the Windows watch"]
    fn watches_end_while_files_are_saved_and_directories_are_listed() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use wait_timeout::ChildExt;
        // The number of reports is fixed, so this also bounds the whole run.
        const REPORT_LIMIT: Duration = Duration::from_secs(20);

        let temp = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "watcher::tests::watch_end_helper"])
            .args(["--ignored", "--nocapture"])
            .env(WATCH_END_DIRECTORY, temp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (send, reports) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if let Some((_, report)) = line.split_once(WATCH_END_REPORT) {
                    let _ = send.send(report.to_owned());
                }
            }
        });
        let mut last = "none".to_owned();
        let stopped = loop {
            match reports.recv_timeout(REPORT_LIMIT) {
                Ok(report) => last = report,
                Err(mpsc::RecvTimeoutError::Timeout) => break true,
                Err(mpsc::RecvTimeoutError::Disconnected) => break false,
            }
        };
        if stopped {
            child.kill().unwrap();
        }
        let status = child.wait_timeout(REPORT_LIMIT).unwrap();
        assert!(
            status.is_some(),
            "the child did not end; last report: {last}"
        );
        reader.join().unwrap();
        println!("last report: {last}");
        assert!(!stopped, "a thread is blocked; last report: {last}");
        assert!(status.unwrap().success(), "the child failed: {last}");
        assert!(last.starts_with("finished"), "last report: {last}");
        temp.close().unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "launched as a child process by watches_end_while_files_are_saved_and_directories_are_listed"]
    fn watch_end_helper() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
        const ENDS: usize = 20_000;
        const ENDS_PER_REPORT: usize = 500;
        let Some(root) = std::env::var_os(WATCH_END_DIRECTORY).map(PathBuf::from) else {
            return;
        };
        let watched = root.join("abc100");
        // Nothing changes here, so a thread blocked on this directory stays blocked.
        let listed = root.join("abc101");
        std::fs::create_dir(&watched).unwrap();
        std::fs::create_dir(&listed).unwrap();

        let running = Arc::new(AtomicBool::new(true));
        let saves = Arc::new(AtomicUsize::new(0));
        let lists = Arc::new(AtomicUsize::new(0));
        let mut workers = Vec::new();
        for name in ["A.py", "B.py"] {
            let (running, saves, path) = (running.clone(), saves.clone(), watched.join(name));
            workers.push(std::thread::spawn(move || {
                while running.load(Relaxed) {
                    if std::fs::write(&path, "pass\n").is_ok() {
                        saves.fetch_add(1, Relaxed);
                    }
                }
            }));
        }
        for _ in 0..3 {
            let (running, lists, listed) = (running.clone(), lists.clone(), listed.clone());
            workers.push(std::thread::spawn(move || {
                while running.load(Relaxed) {
                    assert_eq!(std::fs::read_dir(&listed).unwrap().count(), 0);
                    lists.fetch_add(1, Relaxed);
                }
            }));
        }
        let watcher = FileWatcher::new(&watched).unwrap();
        let batch = watcher
            .next_batch_timeout_with_cancel(Duration::from_secs(10), &|| false)
            .unwrap();
        assert!(
            batch.is_some_and(|paths| !paths.is_empty()),
            "no save was reported"
        );
        drop(watcher);

        // Half of the ends use the single-contest watcher, whose Drop is not confirmed, and
        // half the Workspace watcher, as when Refresh removes one directory.
        let mut workspace = WorkspaceFileWatcher::new().unwrap();
        let mut reported = (0, 0);
        for end in 1..=ENDS {
            if end % 2 == 0 {
                workspace.register(&watched).unwrap();
                workspace.unregister(&watched).unwrap();
                workspace.confirm_released().unwrap();
            } else {
                drop(FileWatcher::new(&watched).unwrap());
                assert_eq!(std::fs::read_dir(&listed).unwrap().count(), 0);
            }
            if end % ENDS_PER_REPORT == 0 {
                // Saves and listings must still advance. They may do so only during this wait,
                // so this does not show that they overlapped this group of ends.
                while saves.load(Relaxed) == reported.0 || lists.load(Relaxed) == reported.1 {
                    std::thread::yield_now();
                }
                reported = (saves.load(Relaxed), lists.load(Relaxed));
                let (saves, lists) = reported;
                println!("\n{WATCH_END_REPORT}ends={end} saves={saves} lists={lists}");
            }
        }
        workspace.register(&watched).unwrap();
        workspace
            .close(vec![watched], Duration::from_secs(5))
            .unwrap();
        running.store(false, Relaxed);
        for worker in workers {
            worker.join().unwrap();
        }
        let (saves, lists) = reported;
        println!("\n{WATCH_END_REPORT}finished ends={ENDS} saves={saves} lists={lists}");
    }

    /// Windows: `unregister` only queues the request in notify 8, and an open directory
    /// handle blocks renaming its ancestors. After `confirm_released`, the ancestor of
    /// every unregistered directory can be renamed at once.
    #[cfg(windows)]
    #[test]
    fn confirmed_release_allows_renaming_the_ancestor_at_once() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        let moved = temp.path().join("moved");
        let watched = parent.join("contest");
        std::fs::create_dir_all(&watched).unwrap();
        let mut watcher = WorkspaceFileWatcher::new().unwrap();
        for _ in 0..200 {
            watcher.register(&watched).unwrap();
            assert!(
                std::fs::rename(&parent, &moved).is_err(),
                "a registered directory blocks renaming its ancestor"
            );
            watcher.unregister(&watched).unwrap();
            watcher.confirm_released().unwrap();
            std::fs::rename(&parent, &moved).unwrap();
            std::fs::rename(&moved, &parent).unwrap();
        }
    }
}
