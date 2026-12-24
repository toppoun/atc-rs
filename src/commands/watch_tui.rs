#[path = "watch_tui/saved_view.rs"]
mod saved_view;

use crate::app_context::AppContext;
use crate::auth::{AuthSnapshot, SessionAuth};
use crate::config::{Config, RunnerConfig};
use crate::error::AppError;
use crate::model::{Contest, Problem};
use crate::source_name::SourceName;
use crate::workspace::{self, TestsHealth};
use crate::workspace_registry::store::{RegistryApply, RegistryLoad, RegistryStore};
use crate::workspace_registry::{
    DirectoryIdentity, EntryRef, RegistryEntry, RegistryMutation, RegistryMutationResult,
    VerifiedWorkspace,
};
use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::attempt_executor::RunContext;
use super::contest::{ContestTargetHealth, inspect_contest_view_target};
use super::refresh::PreparedRefresh;
use super::watch_worker::RunWorker;
use super::workspace_watch::{WatchSlotRef, WorkspaceWatcher};
use crate::tui::app::{PersistedUserInputState, UserInputState};
use crate::tui::debug_hub::DebugHub;
use crate::tui::debugged_source::DebuggedSource;
use crate::tui::detail_analysis::DetailAnalysisWorker;
use crate::tui::message::{Message, RunGeneration, RunResults};
use crate::ui::Reporter;
use crate::watcher;

use super::watch_source::ContestSources;

const WATCHER_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug)]
struct WatchCleanupError {
    primary_name: Option<&'static str>,
    primary: io::Error,
    cleanup: Vec<(&'static str, io::Error)>,
}

impl fmt::Display for WatchCleanupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(name) = self.primary_name {
            write!(formatter, "{name} failed: {}", self.primary)?;
        } else {
            write!(formatter, "{}", self.primary)?;
        }
        for (name, error) in &self.cleanup {
            write!(formatter, "; {name} also failed: {error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for WatchCleanupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.primary)
    }
}

fn with_cleanup_errors(
    primary_name: Option<&'static str>,
    primary: io::Error,
    cleanup: Vec<(&'static str, io::Error)>,
) -> io::Error {
    io::Error::new(
        primary.kind(),
        WatchCleanupError {
            primary_name,
            primary,
            cleanup,
        },
    )
}

pub(super) fn combine_primary_and_cleanup_results<const N: usize>(
    primary: io::Result<()>,
    cleanup_results: [(&'static str, io::Result<()>); N],
) -> io::Result<()> {
    let cleanup_errors = cleanup_results
        .into_iter()
        .filter_map(|(name, result)| result.err().map(|error| (name, error)))
        .collect::<Vec<_>>();

    match primary {
        Err(primary) if cleanup_errors.is_empty() => Err(primary),
        Err(primary) => Err(with_cleanup_errors(None, primary, cleanup_errors)),
        Ok(()) => {
            let mut errors = cleanup_errors.into_iter();
            let Some((first_name, first_error)) = errors.next() else {
                return Ok(());
            };
            let Some(second) = errors.next() else {
                return Err(first_error);
            };

            let cleanup = std::iter::once(second).chain(errors).collect();
            Err(with_cleanup_errors(Some(first_name), first_error, cleanup))
        }
    }
}

struct TuiCleanupResults {
    submission_workers: io::Result<()>,
    contest_session: io::Result<()>,
    terminal_restore: io::Result<()>,
}

fn run_tui_cleanup(
    root_lifetime: &mut impl RootLifetimeOperations,
    shutdown_contest_session: impl FnOnce() -> io::Result<()>,
) -> TuiCleanupResults {
    // Keep the terminal managed until every background producer has stopped. Each operation is
    // evaluated independently so an earlier cleanup error can never skip terminal restoration.
    root_lifetime.request_stop_submissions();
    let submission_workers = root_lifetime.shutdown_submissions();
    let contest_session = shutdown_contest_session();
    let terminal_restore = root_lifetime.restore_terminal();
    TuiCleanupResults {
        submission_workers,
        contest_session,
        terminal_restore,
    }
}

#[derive(Debug)]
struct WatchStageError<E> {
    context: &'static str,
    source: E,
}

impl<E: fmt::Display> fmt::Display for WatchStageError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.context, self.source)
    }
}

impl<E> std::error::Error for WatchStageError<E>
where
    E: std::error::Error + Send + Sync + 'static,
{
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn io_error_with_context(context: &'static str, source: io::Error) -> io::Error {
    io::Error::new(source.kind(), WatchStageError { context, source })
}

fn app_error_with_context(context: &'static str, source: AppError) -> io::Error {
    io::Error::other(WatchStageError { context, source })
}

#[derive(Debug)]
enum RefreshRecoveryFailure {
    Load(AppError),
    Start(io::Error),
}

impl fmt::Display for RefreshRecoveryFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(error) => write!(formatter, "recovery contest load failed: {error}"),
            Self::Start(error) => write!(
                formatter,
                "recovery contest session startup failed: {error}"
            ),
        }
    }
}

impl std::error::Error for RefreshRecoveryFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Load(error) => Some(error),
            Self::Start(error) => Some(error),
        }
    }
}

#[derive(Debug)]
struct RefreshApplyRecoveryError {
    apply: AppError,
    recovery: RefreshRecoveryFailure,
}

impl fmt::Display for RefreshApplyRecoveryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "refresh apply failed: {}; {}",
            self.apply, self.recovery
        )
    }
}

impl std::error::Error for RefreshApplyRecoveryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.apply)
    }
}

#[derive(Debug)]
struct RefreshRebuild<S> {
    session: S,
    frontend_state: crate::tui::RefreshFrontendState,
}

struct RefreshRebuildHooks<Shutdown, Apply, Load, Start> {
    shutdown: Shutdown,
    apply: Apply,
    load: Load,
    start: Start,
}

fn rebuild_contest_session_after_refresh<'a, S, I, P, Shutdown, Apply, Load, Start>(
    old_session: S,
    prepared: P,
    destination: &'a Path,
    contest_id: &'a str,
    resume: crate::tui::RefreshResumeState,
    hooks: RefreshRebuildHooks<Shutdown, Apply, Load, Start>,
) -> io::Result<RefreshRebuild<S>>
where
    Shutdown: FnOnce(S) -> io::Result<()>,
    Apply: FnOnce(P) -> Result<(), AppError>,
    Load: FnOnce(&'a Path, &'a str) -> Result<I, AppError>,
    Start: FnOnce(I) -> io::Result<S>,
{
    let RefreshRebuildHooks {
        shutdown,
        apply,
        load,
        start,
    } = hooks;
    shutdown(old_session).map_err(|error| {
        io_error_with_context(
            "contest session shutdown failed before refresh apply",
            error,
        )
    })?;

    match apply(prepared) {
        Ok(()) => {
            let input = load(destination, contest_id).map_err(|error| {
                app_error_with_context(
                    "refresh installed but refreshed session could not be loaded",
                    error,
                )
            })?;
            let session = start(input).map_err(|error| {
                io_error_with_context(
                    "refresh installed but refreshed session could not start",
                    error,
                )
            })?;
            Ok(RefreshRebuild {
                session,
                frontend_state: crate::tui::RefreshFrontendState::after_success(resume),
            })
        }
        Err(apply_error) => {
            let apply_message = format!("refresh apply failed: {apply_error}");
            let input = match load(destination, contest_id) {
                Ok(input) => input,
                Err(recovery) => {
                    return Err(io::Error::other(RefreshApplyRecoveryError {
                        apply: apply_error,
                        recovery: RefreshRecoveryFailure::Load(recovery),
                    }));
                }
            };
            let session = match start(input) {
                Ok(session) => session,
                Err(recovery) => {
                    return Err(io::Error::other(RefreshApplyRecoveryError {
                        apply: apply_error,
                        recovery: RefreshRecoveryFailure::Start(recovery),
                    }));
                }
            };
            Ok(RefreshRebuild {
                session,
                frontend_state: crate::tui::RefreshFrontendState::after_apply_failure(
                    resume,
                    apply_message,
                ),
            })
        }
    }
}

struct WatcherThread {
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<io::Result<()>>>,
}

impl WatcherThread {
    fn request_stop(&self) {
        self.shutdown.store(true, Ordering::Release);
    }

    fn join(&mut self) -> io::Result<()> {
        let Some(handle) = self.handle.take() else {
            return Ok(());
        };

        handle.join().map_err(|_| {
            io::Error::other("filesystem watcher thread panicked before reporting")
        })??;
        Ok(())
    }

    fn stop(mut self) -> io::Result<()> {
        self.request_stop();
        self.join()
    }
}

impl Drop for WatcherThread {
    fn drop(&mut self) {
        self.request_stop();
        let _ = self.join();
    }
}

fn start_watcher(
    destination: &Path,
    contest: &Contest,
    debugged: DebuggedSource,
    tx: mpsc::Sender<Message>,
) -> io::Result<WatcherThread> {
    let sources = ContestSources::new(destination, contest);
    let contest_id = contest.contest_id.clone();

    let file_watcher = watcher::FileWatcher::new(destination)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let thread_shutdown = Arc::clone(&shutdown);
    let panic_tx = tx.clone();

    let handle = thread::Builder::new()
        .name("atc-watch-fs".to_string())
        .spawn(move || {
            run_watcher_guarded(panic_tx, || {
                while !thread_shutdown.load(Ordering::Acquire) {
                    let paths = match file_watcher
                        .next_batch_timeout_with_cancel(WATCHER_POLL_INTERVAL, &|| {
                            thread_shutdown.load(Ordering::Acquire)
                        }) {
                        Ok(Some(paths)) => paths,
                        Ok(None) => continue,

                        Err(error) => {
                            let _ = tx.send(Message::WatcherFailed(error));
                            return;
                        }
                    };

                    let changed = |name: &_| debugged.changed(&contest_id, name);
                    if !send_source_changes(paths, &sources, changed, &tx) {
                        return;
                    }
                }
            })
        })?;

    Ok(WatcherThread {
        shutdown,
        handle: Some(handle),
    })
}

fn run_watcher_guarded(panic_tx: mpsc::Sender<Message>, run: impl FnOnce()) -> io::Result<()> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    if result.is_ok() {
        return Ok(());
    }

    let error = io::Error::other("filesystem watcher thread panicked");
    let _ = panic_tx.send(Message::WatcherFailed(io::Error::new(
        error.kind(),
        error.to_string(),
    )));
    Err(error)
}

/// Tells `changed` every source of `paths` right away, whatever becomes of its test.
fn send_source_changes(
    paths: Vec<watcher::DetectedPath>,
    sources: &ContestSources,
    changed: impl Fn(&SourceName),
    tx: &mpsc::Sender<Message>,
) -> bool {
    for watcher::DetectedPath { path, detected_at } in paths {
        // Any file directly in the Contest directory whose name is a source of a known
        // label, including one created after the watch started.
        let Some((problem, name)) = sources.classify(&path) else {
            continue;
        };
        changed(&name);

        // notify rename events contain both old and new paths. Resolve each source path
        // against the post-debounce filesystem state, including missing paths. A path that
        // is no longer a runnable source (deleted, replaced by a link, or a Stress helper
        // alias) is a removal; it clears the selection only if it is the selected source.
        let message = if sources.is_runnable(&name) {
            Message::SourceChanged {
                problem,
                path,
                name,
                detected_at,
            }
        } else {
            Message::SourceRemoved {
                problem,
                path,
                name,
            }
        };

        if tx.send(message).is_err() {
            return false;
        }
    }

    true
}

pub(crate) fn watch_tui(cli_contest: Option<&str>) -> Result<(), AppError> {
    let cwd = std::env::current_dir()?;
    let app_context = AppContext::from_launch_root(&cwd)?;
    let destination = match (&app_context, cli_contest) {
        (AppContext::Workspace { .. }, Some(contest_id)) => {
            workspace::resolve_active_workspace_contest_path(&cwd, contest_id)?
        }
        _ => workspace::resolve_contest_target(&cwd, cli_contest)?,
    };
    let config = Config::load()?;
    let auth_snapshot = AuthSnapshot::load();
    let auth = SessionAuth::from_snapshot(&auth_snapshot);

    watch_tui_at(&destination, cli_contest, app_context, config, auth)
}

pub(crate) fn run_application() -> Result<(), AppError> {
    let cwd = std::env::current_dir()?;
    run_application_at_with(&cwd, |mut location| {
        let mut preferences = crate::tui::FrontendPreferences::default();
        let registry = crate::paths::registry_location()
            .map(RegistryStore::new)
            .map_err(|error| error.to_string());
        run_bare_application(
            &mut location,
            &mut preferences,
            registry.as_ref().map_err(String::as_str),
            crate::tui::TerminaSession::start,
        )
    })
}

fn run_application_at_with<T>(
    launch_root: &Path,
    start_application: impl FnOnce(AppLocation) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let app_context = AppContext::from_launch_root(launch_root)?;
    let location = match app_context {
        AppContext::Workspace { .. } => AppLocation::Workspace(WorkspaceRuntime::from_location(
            app_context,
            RootLocation::WorkspaceHome,
        )),
        AppContext::Standalone { .. } => {
            AppLocation::GlobalHome(crate::tui::GlobalHomeState::new(launch_root.to_path_buf()))
        }
    };
    start_application(location)
}

pub(super) fn watch_tui_at(
    destination: &Path,
    expected_contest_id: Option<&str>,
    app_context: AppContext,
    config: Config,
    auth: Arc<SessionAuth>,
) -> Result<(), AppError> {
    let runs = WorkspaceRuns::default();
    let session = start_direct_contest_session_with_hooks(
        destination,
        expected_contest_id,
        &app_context,
        ContestEnvironment::from_snapshots(config, auth),
        &runs,
        || {},
        |_| Ok(()),
    )?;

    run_root_tui(app_context, RootLocation::Contest(session), runs)
}

fn start_direct_contest_session_with_hooks(
    destination: &Path,
    expected_contest_id: Option<&str>,
    app_context: &AppContext,
    environment: ContestEnvironment,
    runs: &WorkspaceRuns,
    before_final_revalidation: impl FnOnce(),
    after_start_stage: impl FnMut(SessionStartStage) -> io::Result<()>,
) -> Result<ContestSession, AppError> {
    let initial_input = PreparedWatchInput::load(destination, expected_contest_id)?;
    let entry = PreparedContestEntry {
        input: initial_input,
        environment,
    };
    let finalized =
        finalize_prepared_contest_entry_with_hook(entry, app_context, before_final_revalidation)?;
    Ok(ContestSession::start_finalized_entry_with_hook(
        finalized,
        app_context,
        runs,
        after_start_stage,
    )?)
}

enum RootLocation {
    WorkspaceHome,
    Contest(ContestSession),
    /// A contest session has been removed for consuming shutdown, but Home is not committed yet.
    ContestShutdown,
}

/// Application-level location. Global Home has no long-lived Config or `SubmissionHub`; Config is
/// loaded only for a Home action or a new Contest entry.
enum AppLocation {
    GlobalHome(crate::tui::GlobalHomeState),
    Workspace(WorkspaceRuntime),
}

/// Mandatory state for one workspace TUI lifetime.
///
/// The existing direct `atc c` compatibility path may start in a standalone contest, but only a
/// workspace context can enter Workspace Home.
struct WorkspaceRuntime<S = crate::tui::SubmissionHub> {
    app_context: AppContext,
    submissions: S,
    location: RootLocation,
    runs: WorkspaceRuns,
}

/// The Workspace watcher and its run worker live for the Workspace runtime. Workspace Home
/// suspends the watcher and ends the execution session; it does not stop either thread.
#[derive(Default)]
struct WorkspaceRuns {
    worker: OnceCell<Arc<RunWorker>>,
    /// What is debugged. Every worker of the runtime tells it which generations of runs have not
    /// ended, also one that replaced another in Workspace Home.
    debug: Rc<RefCell<DebugHub>>,
    closed: Cell<bool>,
    // Keep the chosen mode through display switches and Refresh until Workspace Home.
    cross_contest: Cell<Option<bool>>,
    workspace_watcher: RefCell<Option<WorkspaceWatcher>>,
    /// Saves accepted through this sequence belong to an execution session that Workspace
    /// Home ended, so a saved source view never offers them.
    saves_from: Cell<u64>,
    /// The process-wide Workspace watch slot (one per runtime in test builds).
    slot: WatchSlotRef,
}

impl WorkspaceRuns {
    fn worker(&self) -> io::Result<&Arc<RunWorker>> {
        if self.closed.get() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "workspace execution is closed",
            ));
        }
        if self.worker.get().is_none() {
            assert!(
                self.worker
                    .set(Arc::new(RunWorker::start_workspace_with(
                        self.debug.borrow().holds()
                    )?))
                    .is_ok()
            );
        }
        Ok(self
            .worker
            .get()
            .expect("workspace run worker was initialized"))
    }

    fn open_workspace_registration(
        &self,
        root: &Path,
        destination: &Path,
        contest: &Contest,
        config: &RunnerConfig,
    ) -> io::Result<(RunGeneration, RunResults)> {
        let mut watcher = self.workspace_watcher.borrow_mut();
        if watcher.is_none() {
            WorkspaceWatcher::ensure_available(&self.slot)?;
            *watcher = Some(WorkspaceWatcher::start(
                root,
                config.clone(),
                self.worker()?.clone(),
                self.debug.borrow().debugged_source(),
                &self.slot,
            )?);
            self.saves_from.set(0);
        }
        let attached = watcher
            .as_ref()
            .unwrap()
            .attach_view(destination, contest)?;
        if let Some(through) = attached.resumed_through {
            self.saves_from.set(through);
        }
        Ok(attached.registration)
    }

    /// Before an entry from Workspace Home: keep a suspended watcher only if it can serve
    /// the entry's Config. Turning Cross-Contest Watch off, a changed Runner Config, or a
    /// watcher or worker that has ended rebuilds both threads as a first entry does.
    fn prepare_home_entry(&mut self, config: &Config) -> io::Result<()> {
        let reusable = match self.workspace_watcher.borrow().as_ref() {
            None => return WorkspaceWatcher::ensure_available(&self.slot),
            Some(watcher) => {
                config.watch.cross_contest
                    && !watcher.is_finished()
                    && watcher.config() == &config.runner
                    && self
                        .worker
                        .get()
                        .is_some_and(|worker| !worker.is_stopping())
            }
        };
        if reusable {
            return Ok(());
        }
        self.stop_workspace_runs()?;
        WorkspaceWatcher::ensure_available(&self.slot)
    }

    /// Workspace Home: suspends a Workspace watcher and ends its execution session. If the
    /// watcher cannot be suspended, both threads are stopped so nothing runs in Home.
    fn enter_home(&mut self) -> io::Result<()> {
        let suspended = match self.workspace_watcher.borrow().as_ref() {
            None => return Ok(()),
            Some(watcher) => watcher.suspend(),
        };
        suspended.or_else(|error| {
            combine_primary_and_cleanup_results(
                Err(error),
                [("Workspace watch shutdown", self.stop_workspace_runs())],
            )
        })
    }

    fn stop_workspace_runs(&mut self) -> io::Result<()> {
        let watching = self.stop_workspace_watch();
        let execution = self.stop_worker();
        combine_primary_and_cleanup_results(watching, [("Workspace execution shutdown", execution)])
    }

    fn request_stop(&self) {
        self.closed.set(true);
        if let Some(watcher) = self.workspace_watcher.borrow().as_ref() {
            watcher.request_stop();
        }
        if let Some(worker) = self.worker.get() {
            worker.request_stop();
        }
    }

    fn stop_workspace_watch(&self) -> io::Result<()> {
        self.workspace_watcher
            .borrow_mut()
            .take()
            .map_or(Ok(()), WorkspaceWatcher::stop)
    }

    fn shutdown(&mut self) -> io::Result<()> {
        self.request_stop();
        let watching = self.stop_workspace_watch();
        let execution = self.stop_worker();
        combine_primary_and_cleanup_results(execution, [("Workspace watcher shutdown", watching)])
    }

    fn stop_worker(&mut self) -> io::Result<()> {
        self.worker.take().map_or(Ok(()), |worker| {
            Arc::into_inner(worker)
                .ok_or_else(|| io::Error::other("Workspace watcher still owns the run worker"))?
                .stop_and_join()
        })
    }

    fn return_home(&mut self, session: ContestSession) -> io::Result<()> {
        // Only asks for the end, which a later poll takes.
        self.debug.borrow_mut().leave_all();
        // Close admission and stop the attempt before the view is shut down.
        let home = self.enter_home();
        let view = self.retire_contest(session);
        self.cross_contest.set(None);
        combine_primary_and_cleanup_results(view, [("Workspace watch suspension", home)])
    }

    // Workspace-watched views detach from a live generation. Legacy navigation retires it.
    fn retire_contest(&self, session: ContestSession) -> io::Result<()> {
        session.request_stop();
        if session.workspace_watched {
            return session.shutdown();
        }
        (self.debug.borrow_mut()).leave_contest(session.run_generation.scope().contest_id());
        let retirement = self.worker.get().map_or(Ok(()), |worker| {
            worker.invalidate_and_join(session.run_generation.scope())
        });
        combine_primary_and_cleanup_results(
            retirement,
            [("contest view shutdown", session.shutdown())],
        )
    }
}

enum WorkspaceOpenOutcome<S = crate::tui::SubmissionHub> {
    Opened(WorkspaceRuntime<S>, Option<DirectoryIdentity>),
    NotWorkspace(Option<DirectoryIdentity>),
}

impl WorkspaceRuntime {
    fn from_location(app_context: AppContext, location: RootLocation) -> Self {
        assert!(
            matches!(&app_context, AppContext::Workspace { .. })
                || matches!(&location, RootLocation::Contest(_)),
            "a standalone root runtime requires an active direct contest"
        );
        assert!(
            !matches!(&location, RootLocation::WorkspaceHome)
                || matches!(&app_context, AppContext::Workspace { .. }),
            "Workspace Home requires a workspace application context"
        );
        Self {
            app_context,
            submissions: crate::tui::SubmissionHub::new(),
            location,
            runs: WorkspaceRuns::default(),
        }
    }

    fn open(path: &Path) -> Result<WorkspaceOpenOutcome, AppError> {
        open_workspace_runtime_with(path, crate::tui::SubmissionHub::new)
    }
}

fn open_workspace_runtime_with<S>(
    path: &Path,
    create_submissions: impl FnOnce() -> S,
) -> Result<WorkspaceOpenOutcome<S>, AppError> {
    let checked = workspace::inspect_launcher_workspace(path)?;
    if !checked.initialized {
        return Ok(WorkspaceOpenOutcome::NotWorkspace(checked.identity));
    }
    Ok(WorkspaceOpenOutcome::Opened(
        WorkspaceRuntime {
            app_context: AppContext::Workspace {
                root: path.to_path_buf(),
            },
            submissions: create_submissions(),
            location: RootLocation::WorkspaceHome,
            runs: WorkspaceRuns::default(),
        },
        checked.identity,
    ))
}

impl<S> WorkspaceRuntime<S> {
    fn request_stop_active_contest(&self) {
        self.runs.request_stop();
        if let RootLocation::Contest(session) = &self.location {
            session.request_stop();
        }
    }

    fn shutdown_active_contest(&mut self) -> io::Result<()> {
        self.request_stop_active_contest();
        shutdown_workspace_contest(&mut self.runs, &mut self.location)
    }
}

fn shutdown_workspace_contest(
    runs: &mut WorkspaceRuns,
    location: &mut RootLocation,
) -> io::Result<()> {
    let execution = runs.shutdown();
    let view = match std::mem::replace(location, RootLocation::WorkspaceHome) {
        RootLocation::Contest(session) => session.shutdown(),
        RootLocation::WorkspaceHome | RootLocation::ContestShutdown => Ok(()),
    };
    combine_primary_and_cleanup_results(execution, [("contest view shutdown", view)])
}

trait WorkspaceSubmissionLifetime {
    fn hub(&mut self) -> &mut crate::tui::SubmissionHub;
    fn request_stop(&mut self);
    fn shutdown(&mut self) -> io::Result<()>;
}

impl WorkspaceSubmissionLifetime for crate::tui::SubmissionHub {
    fn hub(&mut self) -> &mut crate::tui::SubmissionHub {
        self
    }

    fn request_stop(&mut self) {
        crate::tui::SubmissionHub::request_stop(self);
    }

    fn shutdown(&mut self) -> io::Result<()> {
        crate::tui::SubmissionHub::shutdown(self)
    }
}

trait RootTerminalLifetime {
    fn mouse_mode_label(&self) -> &'static str;
    fn mouse_trace_line(&self) -> Option<String>;
    fn restore(&mut self) -> io::Result<()>;
}

impl RootTerminalLifetime for crate::tui::TerminaSession {
    fn mouse_mode_label(&self) -> &'static str {
        crate::tui::TerminaSession::mouse_mode_label(self)
    }

    fn mouse_trace_line(&self) -> Option<String> {
        crate::tui::TerminaSession::mouse_trace_line(self)
    }

    fn restore(&mut self) -> io::Result<()> {
        crate::tui::TerminaSession::restore(self)
    }
}

trait WorkspaceTerminal: RootTerminalLifetime + crate::tui::HomeTerminal {
    fn run_contest_frontend<R>(
        &mut self,
        session: &mut ContestSession,
        app_context: &AppContext,
        preferences: &mut crate::tui::FrontendPreferences,
        submissions: &mut crate::tui::SubmissionHub,
        frontend: crate::tui::SessionFrontend<R>,
    ) -> io::Result<crate::tui::SessionExit>
    where
        R: FnMut(&str) -> crate::tui::ContestSwitchResolution;
}

impl WorkspaceTerminal for crate::tui::TerminaSession {
    fn run_contest_frontend<R>(
        &mut self,
        session: &mut ContestSession,
        app_context: &AppContext,
        preferences: &mut crate::tui::FrontendPreferences,
        submissions: &mut crate::tui::SubmissionHub,
        frontend: crate::tui::SessionFrontend<R>,
    ) -> io::Result<crate::tui::SessionExit>
    where
        R: FnMut(&str) -> crate::tui::ContestSwitchResolution,
    {
        session.run_frontend(self, app_context, preferences, submissions, frontend)
    }
}

trait ApplicationTerminal: WorkspaceTerminal + crate::tui::GlobalHomeTerminal {}

impl<T> ApplicationTerminal for T where T: WorkspaceTerminal + crate::tui::GlobalHomeTerminal {}

trait RootLifetimeOperations {
    fn request_stop_submissions(&mut self);
    fn shutdown_submissions(&mut self) -> io::Result<()>;
    fn restore_terminal(&mut self) -> io::Result<()>;
}

struct LiveRootLifetime<'a, S, T> {
    submissions: &'a mut S,
    terminal: &'a mut T,
}

impl<S, T> RootLifetimeOperations for LiveRootLifetime<'_, S, T>
where
    S: WorkspaceSubmissionLifetime,
    T: RootTerminalLifetime,
{
    fn request_stop_submissions(&mut self) {
        self.submissions.request_stop();
    }

    fn shutdown_submissions(&mut self) -> io::Result<()> {
        self.submissions.shutdown()
    }

    fn restore_terminal(&mut self) -> io::Result<()> {
        self.terminal.restore()
    }
}

#[derive(Debug)]
enum ContestRootExit {
    Quit,
    SwitchContest,
    DisplaySavedContest,
    RefreshContest(crate::tui::RefreshResumeState),
}

fn orchestrate_contest_frontend_exit(
    exit: crate::tui::SessionExit,
    location: &mut RootLocation,
    refresh_frontend_state: &mut Option<crate::tui::RefreshFrontendState>,
    _root_lifetime: &mut impl RootLifetimeOperations,
    shutdown_contest: impl FnOnce(ContestSession) -> io::Result<()>,
) -> io::Result<Option<ContestRootExit>> {
    // Keep all root-owned lifetime controls in this boundary. Return Home deliberately uses none
    // of them; tests inject spies here so an accidental stop, shutdown, or restore is observable.
    match exit {
        crate::tui::SessionExit::ReturnToWorkspaceHome => {
            let RootLocation::Contest(old_session) =
                std::mem::replace(location, RootLocation::ContestShutdown)
            else {
                unreachable!("returning Home requires the active contest session")
            };
            shutdown_contest(old_session)?;
            *location = RootLocation::WorkspaceHome;
            *refresh_frontend_state = None;
            Ok(None)
        }
        crate::tui::SessionExit::Quit => Ok(Some(ContestRootExit::Quit)),
        crate::tui::SessionExit::SwitchContest => Ok(Some(ContestRootExit::SwitchContest)),
        crate::tui::SessionExit::DisplaySavedContest => {
            Ok(Some(ContestRootExit::DisplaySavedContest))
        }
        crate::tui::SessionExit::RefreshContest(resume) => {
            Ok(Some(ContestRootExit::RefreshContest(resume)))
        }
    }
}

fn resolve_contest_open(
    app_context: &AppContext,
    contest_id: &str,
) -> crate::tui::ContestSwitchResolution {
    let Some(root) = app_context.workspace_root() else {
        return crate::tui::ContestSwitchResolution::rejected(
            None,
            "contest switching is unavailable outside a workspace".to_string(),
        );
    };

    match PreparedWatchInput::resolve_for_switch(root, contest_id) {
        Ok(SwitchTargetPreparation::Existing(input)) => {
            crate::tui::ContestSwitchResolution::accepted(input.destination)
        }
        Ok(SwitchTargetPreparation::Missing { destination }) => {
            crate::tui::ContestSwitchResolution::missing(destination)
        }
        Ok(SwitchTargetPreparation::RepairRequired { destination }) => {
            crate::tui::ContestSwitchResolution::repair_required(destination)
        }
        Err(SwitchPreparationError { destination, error }) => {
            crate::tui::ContestSwitchResolution::rejected(destination, error.to_string())
        }
    }
}

fn take_prepared_open(
    prepared: &Arc<Mutex<Option<PreparedContestEntry>>>,
) -> Result<PreparedContestEntry, String> {
    prepared
        .lock()
        .map_err(|_| "prepared contest open state is poisoned".to_string())?
        .take()
        .ok_or_else(|| "contest open did not retain its validated prepared contest".to_string())
}

fn run_root_tui(
    app_context: AppContext,
    location: RootLocation,
    runs: WorkspaceRuns,
) -> Result<(), AppError> {
    let mut runtime = WorkspaceRuntime::from_location(app_context, location);
    runtime.runs = runs;
    let mut preferences = crate::tui::FrontendPreferences::default();
    run_root_application(
        &mut runtime,
        &mut preferences,
        crate::tui::TerminaSession::start,
        &mut io::stderr(),
    )
}

fn run_bare_application<T>(
    location: &mut AppLocation,
    preferences: &mut crate::tui::FrontendPreferences,
    registry: Result<&RegistryStore, &str>,
    start_terminal: impl FnOnce() -> io::Result<T>,
) -> Result<(), AppError>
where
    T: ApplicationTerminal,
{
    run_bare_application_with(
        location,
        preferences,
        registry,
        start_terminal,
        WorkspaceRuntime::open,
        workspace::initialize_workspace,
        &mut io::stderr(),
    )
}

/// `stderr` gets what has to be told after the screen of atc is gone.
fn run_bare_application_with<T>(
    location: &mut AppLocation,
    preferences: &mut crate::tui::FrontendPreferences,
    registry: Result<&RegistryStore, &str>,
    start_terminal: impl FnOnce() -> io::Result<T>,
    open_workspace: impl FnMut(&Path) -> Result<WorkspaceOpenOutcome, AppError>,
    initialize_workspace: impl FnMut(&Path) -> io::Result<workspace::WorkspaceInitialization>,
    stderr: &mut dyn Write,
) -> Result<(), AppError>
where
    T: ApplicationTerminal,
{
    let mut terminal = match start_terminal() {
        Ok(terminal) => terminal,
        Err(error) => {
            let contest_cleanup = match location {
                AppLocation::GlobalHome(_) => Ok(()),
                AppLocation::Workspace(runtime) => runtime.shutdown_active_contest(),
            };
            return combine_primary_and_cleanup_results(
                Err(error),
                [("contest session shutdown", contest_cleanup)],
            )
            .map_err(AppError::from);
        }
    };

    let result = run_application_locations_with(
        location,
        &mut terminal,
        preferences,
        registry,
        open_workspace,
        initialize_workspace,
    );
    let mouse_mode_label = terminal.mouse_mode_label();
    let mouse_trace_line = terminal.mouse_trace_line();
    let cleanup_result = match location {
        AppLocation::GlobalHome(_) => combine_primary_and_cleanup_results(
            result,
            [("terminal restoration", terminal.restore())],
        ),
        AppLocation::Workspace(runtime) => {
            runtime.request_stop_active_contest();
            let WorkspaceRuntime {
                submissions,
                location,
                runs,
                ..
            } = runtime;
            let mut root_lifetime = LiveRootLifetime {
                submissions,
                terminal: &mut terminal,
            };
            let cleanup = run_tui_cleanup(&mut root_lifetime, || {
                shutdown_workspace_contest(runs, location)
            });
            drop(root_lifetime);
            combine_primary_and_cleanup_results(
                result,
                [
                    ("terminal restoration", cleanup.terminal_restore),
                    ("contest session shutdown", cleanup.contest_session),
                    ("submission worker shutdown", cleanup.submission_workers),
                ],
            )
        }
    };

    // Explicit restore is followed by Drop so the original platform mode/code page is restored.
    drop(terminal);
    if std::env::var_os("ATC_TUI_MOUSE_TRACE").is_some() {
        eprintln!("atc terminal mouse: {mouse_mode_label}");
        if let Some(trace) = mouse_trace_line {
            eprintln!("{trace}");
        }
    }

    if let AppLocation::Workspace(runtime) = location {
        report_debug_warnings(&runtime.runs.debug, stderr);
    }

    cleanup_result.map_err(AppError::from)
}

enum WorkspaceHistory {
    Direct(Option<DirectoryIdentity>),
    Selected {
        identity: Option<DirectoryIdentity>,
        entry: Option<EntryRef>,
    },
}

fn record_workspace_home(
    registry: Result<&RegistryStore, &str>,
    path: &Path,
    history: WorkspaceHistory,
) -> Option<String> {
    let result = (|| {
        let expected_identity = match &history {
            WorkspaceHistory::Direct(identity) | WorkspaceHistory::Selected { identity, .. } => {
                *identity
            }
        };
        let checked =
            workspace::inspect_launcher_workspace(path).map_err(|error| error.to_string())?;
        if !checked.initialized {
            return Err("Workspace marker is missing".into());
        }
        if expected_identity != checked.identity {
            return Err("Workspace folder changed before recording the open".into());
        }
        let opened = VerifiedWorkspace::from_verified_root(path.to_path_buf(), checked.identity)
            .map_err(|error| error.to_string())?;
        let store = registry.map_err(str::to_owned)?;
        let mutation = match history {
            WorkspaceHistory::Direct(_) => RegistryMutation::RecordDirectWorkspaceOpen(&opened),
            WorkspaceHistory::Selected { entry, .. } => {
                let entry = match entry {
                    Some(entry) => entry,
                    None => match store
                        .apply(RegistryMutation::Register(&opened))
                        .map_err(|error| error.to_string())?
                    {
                        RegistryApply::Applied {
                            result: RegistryMutationResult::Registered(entry),
                            ..
                        }
                        | RegistryApply::NoChange {
                            result: RegistryMutationResult::AlreadyRegistered(entry),
                            ..
                        } => entry,
                        _ => return Err("Workspace registration could not be confirmed".into()),
                    },
                };
                return apply_workspace_open(
                    store,
                    RegistryMutation::RecordWorkspaceOpen {
                        entry: &entry,
                        opened: &opened,
                    },
                );
            }
        };
        apply_workspace_open(store, mutation)
    })();
    result
        .err()
        .map(|error| format!("Workspace history could not be saved: {error}"))
}

fn apply_workspace_open(
    store: &RegistryStore,
    mutation: RegistryMutation<'_>,
) -> Result<(), String> {
    match store.apply(mutation).map_err(|error| error.to_string())? {
        RegistryApply::Applied {
            result: RegistryMutationResult::Recorded(_),
            ..
        } => Ok(()),
        RegistryApply::StaleEntry { .. } => {
            Err("The registration changed. Reload Recent Workspaces with r in Global Home.".into())
        }
        _ => Err("The Workspace history update could not be confirmed".into()),
    }
}

fn validate_recent_registration(
    registry: Result<&RegistryStore, &str>,
    entry: &RegistryEntry,
    identity: Option<DirectoryIdentity>,
) -> Result<(), String> {
    if entry.identity().is_some() && entry.identity() != identity {
        return Err("A different folder now exists at this path. Remove the old entry and open the folder explicitly.".into());
    }
    let reference = entry.entry_ref();
    let store = registry.map_err(str::to_owned)?;
    if let RegistryLoad::Snapshot(snapshot) = store.load().map_err(|error| error.to_string())?
        && snapshot
            .entries_by_recent_use()
            .iter()
            .any(|row| row.entry_ref() == reference)
    {
        return Ok(());
    }
    Err("The registration was removed or changed.\nPress r to reload Recent Workspaces.".into())
}

fn workspace_open_error(path: &Path, error: AppError) -> String {
    let guidance = match &error {
        AppError::Io(error) if error.kind() == io::ErrorKind::InvalidData => {
            "To repair the marker, run atc in this folder.\nPress w in Workspace Home.\n"
        }
        AppError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
            "The Workspace folder is missing or has moved.\n"
        }
        _ => "",
    };
    format!(
        "Could not open workspace {}:\n{guidance}{error}",
        path.display()
    )
}

fn run_application_locations_with<T>(
    location: &mut AppLocation,
    terminal: &mut T,
    preferences: &mut crate::tui::FrontendPreferences,
    registry: Result<&RegistryStore, &str>,
    mut open_workspace: impl FnMut(&Path) -> Result<WorkspaceOpenOutcome, AppError>,
    mut initialize_workspace: impl FnMut(&Path) -> io::Result<workspace::WorkspaceInitialization>,
) -> io::Result<()>
where
    T: ApplicationTerminal,
{
    use crate::tui::GlobalHomeExit;

    let mut history = match location {
        AppLocation::GlobalHome(state) => {
            state.load_recent_workspaces(registry);
            None
        }
        AppLocation::Workspace(runtime) => runtime
            .app_context
            .workspace_root()
            .and_then(|root| workspace::inspect_launcher_workspace(root).ok())
            .filter(|checked| checked.initialized)
            .map(|checked| WorkspaceHistory::Direct(checked.identity)),
    };

    loop {
        let state = match location {
            AppLocation::GlobalHome(state) => state,
            AppLocation::Workspace(runtime) => {
                let root = runtime.app_context.workspace_root().map(Path::to_path_buf);
                return run_workspace_runtime(runtime, terminal, preferences, || {
                    record_workspace_home(registry, root.as_deref()?, history?)
                })
                .map(|WorkspaceExit::Quit| ());
            }
        };

        let (runtime, next_history) = match crate::tui::run_global_home_with_terminal(
            terminal, state, registry,
        )? {
            GlobalHomeExit::Quit => return Ok(()),
            GlobalHomeExit::OpenWorkspace(path) => match open_workspace(&path) {
                Ok(WorkspaceOpenOutcome::Opened(runtime, identity)) => (
                    runtime,
                    WorkspaceHistory::Selected {
                        identity,
                        entry: None,
                    },
                ),
                Ok(WorkspaceOpenOutcome::NotWorkspace(identity)) => {
                    state.show_initialize_workspace_confirmation(path, identity);
                    continue;
                }
                Err(error) => {
                    state.show_workspace_open_error(workspace_open_error(&path, error));
                    continue;
                }
            },
            GlobalHomeExit::OpenRecentWorkspace(entry) => {
                let path = entry.root();
                match open_workspace(path) {
                    Ok(WorkspaceOpenOutcome::Opened(runtime, identity)) => {
                        if let Err(error) = validate_recent_registration(registry, &entry, identity)
                        {
                            state.show_workspace_open_error(format!(
                                "Could not open {}:\n{error}",
                                path.display()
                            ));
                            continue;
                        }
                        (
                            runtime,
                            WorkspaceHistory::Selected {
                                identity,
                                entry: Some(entry.entry_ref()),
                            },
                        )
                    }
                    Ok(WorkspaceOpenOutcome::NotWorkspace(_)) => {
                        state.show_workspace_open_error(format!(
                            "Workspace marker .atc-workspace.toml is missing at {}. Restore it or remove the old entry.",
                            path.display()
                        ));
                        continue;
                    }
                    Err(error) => {
                        state.show_workspace_open_error(workspace_open_error(path, error));
                        continue;
                    }
                }
            }
            GlobalHomeExit::InitializeWorkspace(path, expected_identity) => {
                let initialized =
                    workspace::inspect_launcher_workspace(&path).and_then(|checked| {
                        if checked.identity != expected_identity {
                            return Err(io::Error::other(
                                "Workspace folder changed since confirmation was shown",
                            ));
                        }
                        drop(checked);
                        initialize_workspace(&path)
                    });
                if let Err(error) = initialized {
                    state.show_workspace_initialization_error(format!(
                        "Could not initialize workspace {}:\n{error}",
                        path.display()
                    ));
                    continue;
                }
                match open_workspace(&path) {
                    Ok(WorkspaceOpenOutcome::Opened(runtime, identity))
                        if identity == expected_identity =>
                    {
                        (
                            runtime,
                            WorkspaceHistory::Selected {
                                identity,
                                entry: None,
                            },
                        )
                    }
                    other => {
                        let reason = match other {
                            Ok(WorkspaceOpenOutcome::NotWorkspace(_)) => {
                                "Not an atc workspace".into()
                            }
                            Ok(WorkspaceOpenOutcome::Opened(..)) => {
                                "Workspace folder changed".into()
                            }
                            Err(error) => error.to_string(),
                        };
                        state.show_workspace_initialized_open_error(format!(
                            "Workspace initialized, but opening failed:\n{reason}: {}",
                            path.display()
                        ));
                        continue;
                    }
                }
            }
        };

        terminal.discard_global_home_input_batch()?;
        *location = AppLocation::Workspace(runtime);
        history = Some(next_history);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceExit {
    Quit,
}

/// `stderr` gets what has to be told after the screen of atc is gone.
fn run_root_application<S, T>(
    runtime: &mut WorkspaceRuntime<S>,
    preferences: &mut crate::tui::FrontendPreferences,
    start_terminal: impl FnOnce() -> io::Result<T>,
    stderr: &mut dyn Write,
) -> Result<(), AppError>
where
    S: WorkspaceSubmissionLifetime,
    T: WorkspaceTerminal,
{
    let mut terminal = match start_terminal() {
        Ok(terminal) => terminal,

        Err(error) => {
            let session_result = runtime.shutdown_active_contest();

            return combine_primary_and_cleanup_results(
                Err(error),
                [("contest session shutdown", session_result)],
            )
            .map_err(AppError::from);
        }
    };

    let result = run_workspace_runtime(runtime, &mut terminal, preferences, || None)
        .map(|WorkspaceExit::Quit| ());

    // sample/stress実行中だった場合、runnerまでcancelを先に伝える。
    runtime.request_stop_active_contest();
    let mouse_mode_label = terminal.mouse_mode_label();
    let mouse_trace_line = terminal.mouse_trace_line();
    let WorkspaceRuntime {
        submissions,
        location,
        runs,
        ..
    } = runtime;
    let mut root_lifetime = LiveRootLifetime {
        submissions,
        terminal: &mut terminal,
    };
    let cleanup = run_tui_cleanup(&mut root_lifetime, || {
        shutdown_workspace_contest(runs, location)
    });
    drop(root_lifetime);
    // Explicit restore is followed by Drop so the original platform mode/code page is restored.
    drop(terminal);
    if std::env::var_os("ATC_TUI_MOUSE_TRACE").is_some() {
        eprintln!("atc terminal mouse: {mouse_mode_label}");
        if let Some(trace) = mouse_trace_line {
            eprintln!("{trace}");
        }
    }

    report_debug_warnings(&runs.debug, stderr);

    combine_primary_and_cleanup_results(
        result,
        [
            ("terminal restoration", cleanup.terminal_restore),
            ("contest session shutdown", cleanup.contest_session),
            ("submission worker shutdown", cleanup.submission_workers),
        ],
    )
    .map_err(AppError::from)
}

/// Runs the Workspace until atc ends, also with an error. What was debugged is over then: while the
/// terminal is there, the user can ask for a forced end.
fn run_workspace_runtime<S, T>(
    runtime: &mut WorkspaceRuntime<S>,
    terminal: &mut T,
    preferences: &mut crate::tui::FrontendPreferences,
    first_home_draw: impl FnOnce() -> Option<String>,
) -> io::Result<WorkspaceExit>
where
    S: WorkspaceSubmissionLifetime,
    T: WorkspaceTerminal,
{
    let result = run_workspace_locations(runtime, terminal, preferences, first_home_draw);
    end_debugging(runtime, terminal);
    result
}

/// Asks for the end of the debug session, if there is one, and waits for it.
fn end_debugging<S, T>(runtime: &mut WorkspaceRuntime<S>, terminal: &mut T)
where
    S: WorkspaceSubmissionLifetime,
    T: WorkspaceTerminal,
{
    let debug = Rc::clone(&runtime.runs.debug);
    if debug.borrow().is_active() {
        // First, so that no normal test starts when the session is over.
        runtime.submissions.request_stop();
        runtime.request_stop_active_contest();
    }
    debug.borrow_mut().request_exit();
    crate::tui::debug_exit::wait_for_the_end(&debug, terminal, Instant::now);
}

/// Tells in the terminal what is left of the debugging, after the screen of atc is gone.
fn report_debug_warnings(debug: &RefCell<DebugHub>, stderr: &mut dyn Write) {
    #[cfg(any(target_os = "macos", windows))]
    super::debugger::report_warnings(&debug.borrow(), stderr);
    // Nothing is debugged there.
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = (debug, stderr);
}

fn run_workspace_locations<S, T>(
    runtime: &mut WorkspaceRuntime<S>,
    terminal: &mut T,
    preferences: &mut crate::tui::FrontendPreferences,
    first_home_draw: impl FnOnce() -> Option<String>,
) -> io::Result<WorkspaceExit>
where
    S: WorkspaceSubmissionLifetime,
    T: WorkspaceTerminal,
{
    let app_context = &runtime.app_context;
    let submissions = &mut runtime.submissions;
    let location = &mut runtime.location;
    let runs = &mut runtime.runs;
    let debug = Rc::clone(&runs.debug);
    let prepared_switch = Arc::new(Mutex::new(None));
    let prepared_home_open = Arc::new(Mutex::new(None));
    let prepared_refresh = Arc::new(Mutex::new(None));
    let switch_task = contest_open_task(app_context, Arc::clone(&prepared_switch));
    let home_open_task = contest_open_task(app_context, Arc::clone(&prepared_home_open));
    let mut refresh_frontend_state = None;
    let mut first_home_draw = Some(first_home_draw);
    let mut saved_switch = None;
    let mut initial_saved_source = None;
    loop {
        if matches!(&*location, RootLocation::WorkspaceHome) {
            saved_switch = None;
            initial_saved_source = None;
            match prepared_home_open.lock() {
                Ok(mut pending) => *pending = None,
                Err(_) => {
                    break Err(io::Error::other("prepared contest open state is poisoned"));
                }
            }
            let mut resolve = |contest_id: &str| resolve_contest_open(app_context, contest_id);
            let start_prepared = Arc::clone(&prepared_home_open);
            let workspace_root = app_context
                .workspace_root()
                .expect("Workspace Home is reachable only from a workspace context");
            match crate::tui::run_home_with_terminal(
                terminal,
                workspace_root,
                submissions.hub(),
                &mut resolve,
                Arc::clone(&home_open_task),
                || {
                    let prepared = take_prepared_open(&start_prepared)?;
                    start_home_entry(prepared, app_context, runs).map_err(|error| error.to_string())
                },
                || debug.borrow_mut().poll(Instant::now()),
                || first_home_draw.take().and_then(|record| record()),
            ) {
                Err(error) => break Err(error),
                Ok(crate::tui::HomeExit::Quit) => break Ok(WorkspaceExit::Quit),
                Ok(crate::tui::HomeExit::Contest(session)) => {
                    *location = RootLocation::Contest(session);
                    refresh_frontend_state = None;
                    continue;
                }
            }
        }

        match prepared_switch.lock() {
            Ok(mut pending) => *pending = None,
            Err(_) => {
                break Err(io::Error::other(
                    "prepared contest switch state is poisoned",
                ));
            }
        }
        match prepared_refresh.lock() {
            Ok(mut pending) => *pending = None,
            Err(_) => {
                break Err(io::Error::other("prepared refresh state is poisoned"));
            }
        }
        let RootLocation::Contest(active_session) = &mut *location else {
            unreachable!("Workspace Home is handled before the contest frontend")
        };
        let refresh_task = contest_refresh_task(
            active_session.input.destination.clone(),
            active_session.input.contest.contest_id.clone(),
            Arc::clone(&active_session.environment.auth),
            Arc::clone(&prepared_refresh),
        );
        let refresh_check = prepared_refresh_check(Arc::clone(&prepared_refresh));
        let saved_frontend = if active_session.workspace_watched {
            let coordinator = saved_switch
                .get_or_insert_with(|| {
                    let watcher = runs.workspace_watcher.borrow();
                    let root = app_context
                        .workspace_root()
                        .expect("Workspace view has a root");
                    Rc::new(RefCell::new(saved_view::SavedViewSwitch::new(
                        root.to_path_buf(),
                        watcher
                            .as_ref()
                            .expect("Workspace view has a watcher")
                            .saves(),
                        runs.saves_from.get(),
                    )))
                })
                .clone();
            let visible = active_session.run_generation.scope().clone();
            let run_tx = active_session.run_tx.clone();
            Some(crate::tui::SavedViewFrontend {
                initial_source: initial_saved_source.take(),
                update: Box::new(move |event| {
                    coordinator.borrow_mut().update(event, &visible, &run_tx)
                }),
            })
        } else {
            None
        };
        let frontend = crate::tui::SessionFrontend::new(
            refresh_frontend_state.take(),
            |contest_id: &str| resolve_contest_open(app_context, contest_id),
            Arc::clone(&switch_task),
            refresh_task,
            refresh_check,
        )
        .with_saved_view(saved_frontend)
        .with_debug(Rc::clone(&debug));
        let frontend_result = terminal.run_contest_frontend(
            active_session,
            app_context,
            preferences,
            submissions.hub(),
            frontend,
        );

        let frontend_exit = match frontend_result {
            Err(error) => break Err(error),
            Ok(exit) => exit,
        };
        if frontend_exit == crate::tui::SessionExit::ReturnToWorkspaceHome {
            saved_switch = None;
        }
        let root_exit = {
            let mut root_lifetime = LiveRootLifetime {
                submissions: &mut *submissions,
                terminal: &mut *terminal,
            };
            match orchestrate_contest_frontend_exit(
                frontend_exit,
                location,
                &mut refresh_frontend_state,
                &mut root_lifetime,
                |session| runs.return_home(session),
            ) {
                Ok(root_exit) => root_exit,
                Err(error) => break Err(error),
            }
        };

        // None means Return Home was fully applied above. There is intentionally no caller-side
        // Return arm; falling through starts the next root iteration in the fresh Home state.
        if let Some(root_exit) = root_exit {
            match root_exit {
                ContestRootExit::Quit => break Ok(WorkspaceExit::Quit),
                ContestRootExit::DisplaySavedContest => {
                    let Some((session, source)) = saved_switch
                        .as_ref()
                        .and_then(|switch| switch.borrow_mut().take_next())
                    else {
                        break Err(io::Error::other("saved source switch has no prepared view"));
                    };
                    let RootLocation::Contest(old_session) =
                        std::mem::replace(location, RootLocation::Contest(session))
                    else {
                        unreachable!("saved source switch requires an active contest session")
                    };
                    if let Err(error) = runs.retire_contest(old_session) {
                        break Err(error);
                    }
                    initial_saved_source = Some(source);
                    refresh_frontend_state = None;
                }
                ContestRootExit::SwitchContest => {
                    let prepared = match prepared_switch.lock() {
                        Ok(mut pending) => match pending.take() {
                            Some(prepared) => prepared,
                            None => {
                                break Err(io::Error::other(
                                    "a switch exit did not retain its validated prepared contest",
                                ));
                            }
                        },
                        Err(_) => {
                            break Err(io::Error::other(
                                "prepared contest switch state is poisoned",
                            ));
                        }
                    };
                    let RootLocation::Contest(old_session) =
                        std::mem::replace(location, RootLocation::WorkspaceHome)
                    else {
                        unreachable!("contest switch requires the active contest session")
                    };
                    match switch_to_prepared_contest(old_session, prepared, app_context, runs) {
                        Ok(new_session) => {
                            *location = RootLocation::Contest(new_session);
                            refresh_frontend_state = None;
                        }
                        Err(error) => break Err(error),
                    }
                }
                ContestRootExit::RefreshContest(resume) => {
                    let prepared = match prepared_refresh.lock() {
                        Ok(mut pending) => match pending.take() {
                            Some(prepared) => prepared,
                            None => {
                                break Err(io::Error::other(
                                    "a refresh exit did not retain its prepared refresh",
                                ));
                            }
                        },
                        Err(_) => {
                            break Err(io::Error::other("prepared refresh state is poisoned"));
                        }
                    };
                    let RootLocation::Contest(old_session) =
                        std::mem::replace(location, RootLocation::WorkspaceHome)
                    else {
                        unreachable!("contest refresh requires the active contest session")
                    };
                    let rebuilt = rebuild_active_contest_session_after_refresh(
                        old_session,
                        prepared,
                        resume,
                        app_context,
                        runs,
                    );
                    match rebuilt {
                        Ok(rebuilt) => {
                            *location = RootLocation::Contest(rebuilt.session);
                            refresh_frontend_state = Some(rebuilt.frontend_state);
                        }
                        Err(error) => break Err(error),
                    }
                }
            }
        }
    }
}

fn switch_to_prepared_contest(
    old_session: ContestSession,
    prepared: PreparedContestEntry,
    app_context: &AppContext,
    runs: &WorkspaceRuns,
) -> io::Result<ContestSession> {
    let finalized = match finalize_prepared_contest_entry(prepared, app_context) {
        Ok(finalized) => finalized,
        Err(error) => {
            let error = combine_primary_and_cleanup_results(
                Err(error),
                [(
                    "old contest session shutdown",
                    runs.retire_contest(old_session),
                )],
            )
            .expect_err("a failed final workspace validation must remain an error");
            return Err(error);
        }
    };
    runs.retire_contest(old_session)?;
    ContestSession::start_finalized_entry(finalized, app_context, runs)
}

fn rebuild_active_contest_session_after_refresh(
    old_session: ContestSession,
    prepared: PreparedRefresh,
    resume: crate::tui::RefreshResumeState,
    app_context: &AppContext,
    runs: &WorkspaceRuns,
) -> io::Result<RefreshRebuild<ContestSession>> {
    let refresh_destination = prepared.destination().to_path_buf();
    let refresh_contest_id = prepared.contest_id().to_string();
    if old_session.input.destination != refresh_destination
        || old_session.input.contest.contest_id != refresh_contest_id
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "prepared refresh target does not match the active contest session",
        ));
    }
    let workspace_watched = old_session.workspace_watched;
    let environment = old_session.environment.clone();

    rebuild_contest_session_after_refresh(
        old_session,
        prepared,
        &refresh_destination,
        &refresh_contest_id,
        resume,
        RefreshRebuildHooks {
            shutdown: |session| {
                runs.debug.borrow_mut().leave_contest(&refresh_contest_id);
                if workspace_watched && let Some(watcher) = runs.workspace_watcher.borrow().as_ref()
                {
                    watcher.pause(&refresh_contest_id)?;
                }
                runs.retire_contest(session)
            },
            apply: |prepared| {
                let mut reporter = SilentContestReporter;
                super::refresh::apply_refresh(prepared, &mut reporter)
            },
            load: |destination, contest_id| {
                if workspace_watched && let Some(watcher) = runs.workspace_watcher.borrow().as_ref()
                {
                    watcher.resume(contest_id)?;
                }
                PreparedWatchInput::load(destination, Some(contest_id))
            },
            start: |input| {
                ContestSession::start_entry(
                    PreparedContestEntry { input, environment },
                    app_context,
                    runs,
                )
            },
        },
    )
}

#[derive(Debug, Clone)]
struct ContestEnvironment {
    config: Box<Config>,
    auth: Arc<SessionAuth>,
}

impl ContestEnvironment {
    fn from_snapshots(config: Config, auth: Arc<SessionAuth>) -> Self {
        Self {
            config: Box::new(config),
            auth,
        }
    }

    #[cfg(test)]
    fn new(config: Config) -> Self {
        Self::from_snapshots(
            config,
            SessionAuth::configured_for_test("REVEL_SESSION=contest-test-credential"),
        )
    }
}

#[derive(Debug)]
struct PreparedContestEntry {
    input: PreparedWatchInput,
    environment: ContestEnvironment,
}

/// A new ContestSession entry whose active-workspace identity and routing were checked after all
/// preparation completed. Standalone entries are finalized without workspace routing checks.
struct FinalizedContestEntry(PreparedContestEntry);

fn finalize_prepared_contest_entry(
    entry: PreparedContestEntry,
    app_context: &AppContext,
) -> io::Result<FinalizedContestEntry> {
    finalize_prepared_contest_entry_with_hook(entry, app_context, || {})
}

fn finalize_prepared_contest_entry_with_hook(
    entry: PreparedContestEntry,
    app_context: &AppContext,
    before_final_revalidation: impl FnOnce(),
) -> io::Result<FinalizedContestEntry> {
    before_final_revalidation();
    if let Some(root) = app_context.workspace_root() {
        let contest_id = &entry.input.contest.contest_id;
        let expected_destination = &entry.input.destination;
        let final_destination = workspace::resolve_active_workspace_contest_path(root, contest_id)
            .map_err(|error| {
                io::Error::new(error.kind(), format!("Workspace Config invalid: {error}"))
            })?;
        if final_destination != *expected_destination {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "workspace config changed after preparing contest {contest_id:?}: expected {}, now resolves to {}",
                    expected_destination.display(),
                    final_destination.display()
                ),
            ));
        }
    }
    Ok(FinalizedContestEntry(entry))
}

/// An entry from Workspace Home. A failed entry leaves nothing admitting or running in Home.
fn start_home_entry(
    entry: PreparedContestEntry,
    app_context: &AppContext,
    runs: &mut WorkspaceRuns,
) -> io::Result<ContestSession> {
    let started = runs
        .prepare_home_entry(&entry.environment.config)
        .and_then(|()| start_prepared_contest_entry(entry, app_context, runs));
    started.map_err(|error| {
        combine_primary_and_cleanup_results(
            Err(error),
            [("Workspace watch suspension", runs.enter_home())],
        )
        .expect_err("contest entry failed")
    })
}

fn start_prepared_contest_entry(
    entry: PreparedContestEntry,
    app_context: &AppContext,
    runs: &WorkspaceRuns,
) -> io::Result<ContestSession> {
    ContestSession::start_finalized_entry(
        finalize_prepared_contest_entry(entry, app_context)?,
        app_context,
        runs,
    )
}

#[derive(Debug)]
struct PreparedWatchInput {
    destination: PathBuf,
    contest: Contest,
    sample_counts: Vec<usize>,
    stress_cases: Vec<Option<crate::model::Sample>>,
    stress_load_errors: Vec<Option<String>>,
    user_inputs: Vec<UserInputState>,
}

enum SwitchTargetPreparation {
    Existing(PreparedWatchInput),
    Missing { destination: PathBuf },
    RepairRequired { destination: PathBuf },
}

#[derive(Debug)]
struct SwitchPreparationError {
    destination: Option<PathBuf>,
    error: io::Error,
}

impl PreparedWatchInput {
    fn load(destination: &Path, expected_contest_id: Option<&str>) -> Result<Self, AppError> {
        Self::load_checked(destination, expected_contest_id, None)
    }

    /// Loads the view input. `checked` is the sample check that this preparation has just
    /// made of `destination`; it stands for the sample read only if the manifest loaded here
    /// has the problems it checked. Otherwise the samples are checked here.
    fn load_checked(
        destination: &Path,
        expected_contest_id: Option<&str>,
        checked: Option<Vec<Problem>>,
    ) -> Result<Self, AppError> {
        let (contest, sample_counts, stress_cases, stress_load_errors, user_inputs) =
            load_watch_input_checked(destination, expected_contest_id, checked)?;
        Ok(Self {
            destination: destination.to_path_buf(),
            contest,
            sample_counts,
            stress_cases,
            stress_load_errors,
            user_inputs,
        })
    }

    fn resolve_for_switch(
        root: &Path,
        contest_id: &str,
    ) -> Result<SwitchTargetPreparation, SwitchPreparationError> {
        Self::resolve_for_switch_expected(root, contest_id, None)
    }

    fn resolve_for_switch_expected(
        root: &Path,
        contest_id: &str,
        expected_destination: Option<&Path>,
    ) -> Result<SwitchTargetPreparation, SwitchPreparationError> {
        Self::resolve_for_switch_expected_with_hook(root, contest_id, expected_destination, || {})
    }

    fn resolve_for_switch_expected_with_hook(
        root: &Path,
        contest_id: &str,
        expected_destination: Option<&Path>,
        after_healthy_inspection: impl FnOnce(),
    ) -> Result<SwitchTargetPreparation, SwitchPreparationError> {
        let destination = workspace::resolve_active_workspace_contest_path(root, contest_id)
            .map_err(|error| SwitchPreparationError {
                destination: None,
                error,
            })?;

        if let Some(expected_destination) = expected_destination
            && destination != expected_destination
        {
            return Err(SwitchPreparationError {
                destination: Some(destination.clone()),
                error: io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "workspace config changed while preparing contest {contest_id:?}: expected {}, now resolves to {}",
                        expected_destination.display(),
                        destination.display()
                    ),
                ),
            });
        }

        let (target, checked) =
            inspect_contest_view_target(&destination, contest_id).map_err(|error| {
                SwitchPreparationError {
                    destination: Some(destination.clone()),
                    error,
                }
            })?;
        match target {
            ContestTargetHealth::Healthy => after_healthy_inspection(),
            ContestTargetHealth::MissingDirectory => {
                return Ok(SwitchTargetPreparation::Missing { destination });
            }
            ContestTargetHealth::RepairRequired => {
                return Ok(SwitchTargetPreparation::RepairRequired { destination });
            }
            ContestTargetHealth::UnsupportedVersion(version) => {
                return Err(SwitchPreparationError {
                    destination: Some(destination),
                    error: io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unsupported contest metadata version: {version}"),
                    ),
                });
            }
        }

        let (contest, sample_counts, stress_cases, stress_load_errors, user_inputs) =
            load_watch_input_checked(&destination, Some(contest_id), checked).map_err(|error| {
                SwitchPreparationError {
                    destination: Some(destination.clone()),
                    error,
                }
            })?;

        Ok(SwitchTargetPreparation::Existing(Self {
            destination,
            contest,
            sample_counts,
            stress_cases,
            stress_load_errors,
            user_inputs,
        }))
    }
}

fn contest_open_task(
    app_context: &AppContext,
    prepared_switch: Arc<Mutex<Option<PreparedContestEntry>>>,
) -> crate::tui::ContestSwitchTask {
    let workspace_root = app_context.workspace_root().map(Path::to_path_buf);
    Arc::new(move |request, reporter| {
        let root = workspace_root.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "contest switching is unavailable outside a workspace",
            )
        })?;
        let prepared = prepare_workspace_contest_entry(root, &request, reporter)?;
        *prepared_switch
            .lock()
            .map_err(|_| io::Error::other("prepared contest switch state is poisoned"))? =
            Some(prepared);
        Ok(())
    })
}

fn prepare_workspace_contest_entry(
    root: &Path,
    request: &crate::tui::ContestSwitchRequest,
    reporter: &mut dyn Reporter,
) -> Result<PreparedContestEntry, AppError> {
    prepare_workspace_contest_entry_with(
        root,
        request,
        reporter,
        Config::load,
        AuthSnapshot::load,
        |destination, contest_id, config, auth, reporter| {
            super::contest::create_contest_in_active_workspace(
                root,
                destination,
                contest_id,
                config,
                auth,
                reporter,
            )
        },
        |destination, contest_id, auth, reporter| {
            super::contest::repair_contest_in_active_workspace(
                root,
                destination,
                contest_id,
                auth,
                reporter,
            )
        },
    )
}

fn prepare_workspace_contest_entry_with<L, A, C, R>(
    root: &Path,
    request: &crate::tui::ContestSwitchRequest,
    reporter: &mut dyn Reporter,
    load_config: L,
    load_auth: A,
    create: C,
    repair: R,
) -> Result<PreparedContestEntry, AppError>
where
    L: FnOnce() -> Result<Config, AppError>,
    A: FnOnce() -> Arc<AuthSnapshot>,
    C: FnOnce(&Path, &str, &Config, &Arc<SessionAuth>, &mut dyn Reporter) -> Result<(), AppError>,
    R: FnOnce(&Path, &str, &Arc<SessionAuth>, &mut dyn Reporter) -> Result<(), AppError>,
{
    // Establish the active workspace routing generation before loading Config or mutating the
    // contest. A second strict check is performed by the shared session finalization boundary.
    let destination = workspace::resolve_active_workspace_contest_path(root, &request.contest_id)
        .map_err(|error| {
        io::Error::new(error.kind(), format!("Workspace Config invalid: {error}"))
    })?;
    if destination != request.destination {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "workspace config changed while preparing contest {:?}: expected {}, now resolves to {}",
                request.contest_id,
                request.destination.display(),
                destination.display()
            ),
        )
        .into());
    }

    // Config is established before contest inspection, creation, repair, or worker startup.
    let config = load_config().map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Global Config invalid: {error}"),
        )
    })?;
    let auth_snapshot = load_auth();
    let auth = SessionAuth::from_snapshot(&auth_snapshot);
    let (health, mut checked) = inspect_contest_view_target(&destination, &request.contest_id)?;
    match (request.mutation, health) {
        (crate::tui::ContestSwitchMutation::Open, ContestTargetHealth::Healthy) => {}
        (crate::tui::ContestSwitchMutation::Create, ContestTargetHealth::MissingDirectory) => {
            create(&destination, &request.contest_id, &config, &auth, reporter)?;
        }
        (crate::tui::ContestSwitchMutation::Repair, ContestTargetHealth::RepairRequired) => {
            repair(&destination, &request.contest_id, &auth, reporter)?;
        }
        (_, ContestTargetHealth::UnsupportedVersion(version)) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported contest metadata version: {version}"),
            )
            .into());
        }
        (mutation, actual) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "contest target changed before {mutation:?}: expected matching target, found {actual:?} at {}",
                    destination.display()
                ),
            )
            .into());
        }
    }

    if !matches!(request.mutation, crate::tui::ContestSwitchMutation::Open) {
        checked = verify_mutated_contest_target(&destination, &request.contest_id)?;
    }

    Ok(PreparedContestEntry {
        input: PreparedWatchInput::load_checked(&destination, Some(&request.contest_id), checked)?,
        environment: ContestEnvironment::from_snapshots(config, auth),
    })
}

fn verify_mutated_contest_target(
    destination: &Path,
    contest_id: &str,
) -> io::Result<Option<Vec<Problem>>> {
    let (health, checked) = inspect_contest_view_target(destination, contest_id)?;
    match health {
        ContestTargetHealth::Healthy => Ok(checked),
        ContestTargetHealth::MissingDirectory => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "contest preparation completed but the destination is missing: {}",
                destination.display()
            ),
        )),
        ContestTargetHealth::RepairRequired => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "contest preparation completed but contest data requires repair: {}",
                destination.display()
            ),
        )),
        ContestTargetHealth::UnsupportedVersion(version) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported contest metadata version: {version}"),
        )),
    }
}

fn contest_refresh_task(
    destination: PathBuf,
    contest_id: String,
    auth: Arc<SessionAuth>,
    prepared_refresh: Arc<Mutex<Option<PreparedRefresh>>>,
) -> crate::tui::RefreshContestTask {
    Arc::new(move |reporter| {
        {
            let pending = prepared_refresh
                .lock()
                .map_err(|_| io::Error::other("prepared refresh state is poisoned"))?;
            if pending.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "a prepared refresh is already retained",
                )
                .into());
            }
        }

        let atcoder = super::refresh::create_atcoder_client_from_auth(&auth)?;
        let prepared =
            super::refresh::prepare_refresh(&destination, &contest_id, false, &atcoder, reporter)?;
        let mut pending = prepared_refresh
            .lock()
            .map_err(|_| io::Error::other("prepared refresh state is poisoned"))?;
        if pending.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a prepared refresh was retained concurrently",
            )
            .into());
        }
        *pending = Some(prepared);
        Ok(())
    })
}

fn prepared_refresh_check(
    prepared_refresh: Arc<Mutex<Option<PreparedRefresh>>>,
) -> crate::tui::RefreshPreparedCheck {
    Arc::new(move || {
        prepared_refresh
            .lock()
            .map(|prepared| prepared.is_some())
            .map_err(|_| "prepared refresh state is poisoned".to_string())
    })
}

struct SilentContestReporter;

impl Reporter for SilentContestReporter {
    fn report(&mut self, _event: crate::ui::Event<'_>) {}
}

#[cfg(test)]
fn create_and_prepare_contest_switch_with(
    root: &Path,
    request: &crate::tui::ContestSwitchRequest,
    reporter: &mut dyn Reporter,
    create: impl FnOnce(&Path, &str, &mut dyn Reporter) -> Result<(), AppError>,
) -> Result<PreparedWatchInput, AppError> {
    if request.mutation != crate::tui::ContestSwitchMutation::Create {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "contest switch request is not a create operation",
        )
        .into());
    }

    let target = PreparedWatchInput::resolve_for_switch_expected(
        root,
        &request.contest_id,
        Some(&request.destination),
    )
    .map_err(|error| error.error)?;

    match target {
        SwitchTargetPreparation::Existing(_) => {}
        SwitchTargetPreparation::Missing { ref destination } => {
            create(destination, &request.contest_id, reporter)?;
        }
        SwitchTargetPreparation::RepairRequired { destination } => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "contest creation was requested but metadata requires repair: {}",
                    destination.display()
                ),
            )
            .into());
        }
    }

    match PreparedWatchInput::resolve_for_switch_expected(
        root,
        &request.contest_id,
        Some(&request.destination),
    )
    .map_err(|error| error.error)?
    {
        SwitchTargetPreparation::Existing(prepared) => Ok(prepared),
        SwitchTargetPreparation::Missing { destination } => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "contest creation completed but the destination is still missing: {}",
                destination.display()
            ),
        )
        .into()),
        SwitchTargetPreparation::RepairRequired { destination } => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "contest creation completed but contest data requires repair: {}",
                destination.display()
            ),
        )
        .into()),
    }
}

#[cfg(test)]
fn repair_and_prepare_contest_switch_with(
    root: &Path,
    request: &crate::tui::ContestSwitchRequest,
    reporter: &mut dyn Reporter,
    repair: impl FnOnce(&Path, &str, &mut dyn Reporter) -> Result<(), AppError>,
) -> Result<PreparedWatchInput, AppError> {
    repair_and_prepare_contest_switch_with_final_hook(root, request, reporter, repair, || {})
}

#[cfg(test)]
fn repair_and_prepare_contest_switch_with_final_hook(
    root: &Path,
    request: &crate::tui::ContestSwitchRequest,
    reporter: &mut dyn Reporter,
    repair: impl FnOnce(&Path, &str, &mut dyn Reporter) -> Result<(), AppError>,
    after_final_healthy_inspection: impl FnOnce(),
) -> Result<PreparedWatchInput, AppError> {
    if request.mutation != crate::tui::ContestSwitchMutation::Repair {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "contest switch request is not a repair operation",
        )
        .into());
    }

    match PreparedWatchInput::resolve_for_switch_expected(
        root,
        &request.contest_id,
        Some(&request.destination),
    )
    .map_err(|error| error.error)?
    {
        SwitchTargetPreparation::RepairRequired { ref destination } => {
            repair(destination, &request.contest_id, reporter)?;
        }
        SwitchTargetPreparation::Existing(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "contest no longer requires repair",
            )
            .into());
        }
        SwitchTargetPreparation::Missing { destination } => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "contest repair was requested but the destination is missing: {}",
                    destination.display()
                ),
            )
            .into());
        }
    }

    match PreparedWatchInput::resolve_for_switch_expected_with_hook(
        root,
        &request.contest_id,
        Some(&request.destination),
        after_final_healthy_inspection,
    )
    .map_err(|error| error.error)?
    {
        SwitchTargetPreparation::Existing(prepared) => Ok(prepared),
        SwitchTargetPreparation::Missing { destination } => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "contest repair completed but the destination is missing: {}",
                destination.display()
            ),
        )
        .into()),
        SwitchTargetPreparation::RepairRequired { destination } => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "contest repair completed but contest data still requires repair: {}",
                destination.display()
            ),
        )
        .into()),
    }
}

struct ContestSession {
    // The workspace owns the run worker. Only view-owned workers are joined here.
    watcher_thread: Option<WatcherThread>,
    workspace_watched: bool,
    detail_analysis_worker: Option<DetailAnalysisWorker>,
    run_generation: RunGeneration,
    results: RunResults,
    initial_run_view: Option<crate::tui::run_results::RunView>,
    message_tx: mpsc::Sender<Message>,
    environment: ContestEnvironment,
    input: PreparedWatchInput,
    message_rx: mpsc::Receiver<Message>,
    run_tx: mpsc::Sender<crate::tui::message::RunWorkerCommand>,
    detail_analysis_tx: mpsc::Sender<crate::tui::SessionDetailAnalysisCommand>,
    detail_analysis_rx: mpsc::Receiver<crate::tui::SessionDetailAnalysisResult>,
    #[cfg(test)]
    shutdown_probe: Option<Arc<AtomicUsize>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionStartStage {
    WatcherStarted,
    RunWorkerStarted,
}

impl ContestSession {
    fn start_finalized_entry(
        entry: FinalizedContestEntry,
        app_context: &AppContext,
        runs: &WorkspaceRuns,
    ) -> io::Result<Self> {
        Self::start_finalized_entry_with_hook(entry, app_context, runs, |_| Ok(()))
    }

    fn start_finalized_entry_with_hook(
        entry: FinalizedContestEntry,
        app_context: &AppContext,
        runs: &WorkspaceRuns,
        after_stage: impl FnMut(SessionStartStage) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::start_entry_with_hook(entry.0, app_context, runs, after_stage)
    }

    fn start_entry(
        entry: PreparedContestEntry,
        app_context: &AppContext,
        runs: &WorkspaceRuns,
    ) -> io::Result<Self> {
        Self::start_entry_with_hook(entry, app_context, runs, |_| Ok(()))
    }

    fn start_entry_with_hook(
        entry: PreparedContestEntry,
        app_context: &AppContext,
        runs: &WorkspaceRuns,
        mut after_stage: impl FnMut(SessionStartStage) -> io::Result<()>,
    ) -> io::Result<Self> {
        let PreparedContestEntry { input, environment } = entry;
        let workspace_root = app_context.workspace_root().filter(|_| {
            runs.cross_contest
                .get()
                .unwrap_or(environment.config.watch.cross_contest)
        });
        let local_context = workspace_root
            .is_none()
            .then(|| {
                RunContext::new(
                    input.destination.clone(),
                    &input.contest,
                    environment.config.runner.clone(),
                    app_context.workspace_root(),
                )
            })
            .transpose()?;
        let (message_tx, message_rx) = mpsc::channel();
        let (watcher_thread, registration) = if let Some(root) = workspace_root {
            (
                None,
                Some(runs.open_workspace_registration(
                    root,
                    &input.destination,
                    &input.contest,
                    &environment.config.runner,
                )?),
            )
        } else {
            (
                Some(start_watcher(
                    &input.destination,
                    &input.contest,
                    runs.debug.borrow().debugged_source(),
                    message_tx.clone(),
                )?),
                None,
            )
        };
        let stop_watcher =
            |watcher: Option<WatcherThread>| watcher.map_or(Ok(()), WatcherThread::stop);
        if let Err(error) = after_stage(SessionStartStage::WatcherStarted) {
            drop(message_rx);
            drop(message_tx);
            return Err(combine_primary_and_cleanup_results(
                Err(error),
                [("filesystem watcher shutdown", stop_watcher(watcher_thread))],
            )
            .expect_err("watcher startup hook failed"));
        }
        let run_worker = runs.worker();
        let registration = run_worker
            .as_ref()
            .map_err(|e| io::Error::new(e.kind(), e.to_string()))
            .and_then(|worker| {
                if let Some(registration) = registration {
                    return Ok(registration);
                }
                worker.register_retained(local_context.expect("local watcher has a run context"))
            });
        let (run_generation, results) = match registration {
            Ok(registered) => registered,
            Err(error) => {
                return Err(combine_primary_and_cleanup_results(
                    Err(error),
                    [("filesystem watcher shutdown", stop_watcher(watcher_thread))],
                )
                .expect_err("execution registration failed"));
            }
        };
        let run_worker = run_worker.expect("registration requires a worker");
        let run_tx = run_worker.sender();
        let detail_analysis_worker = match after_stage(SessionStartStage::RunWorkerStarted)
            .and_then(|()| DetailAnalysisWorker::start())
        {
            Ok(worker) => worker,
            Err(error) => {
                if let Some(watcher) = &watcher_thread {
                    watcher.request_stop();
                }
                let retirement = if workspace_root.is_none() {
                    run_worker.invalidate_and_join(run_generation.scope())
                } else {
                    Ok(())
                };
                return Err(combine_primary_and_cleanup_results(
                    Err(error),
                    [
                        ("run scope retirement", retirement),
                        ("filesystem watcher shutdown", stop_watcher(watcher_thread)),
                    ],
                )
                .expect_err("detail worker startup failure must remain an error"));
            }
        };
        if app_context.workspace_root().is_some() {
            runs.cross_contest.set(Some(workspace_root.is_some()));
        }
        Ok(Self::with_view_workers(
            PreparedContestEntry { input, environment },
            watcher_thread,
            (run_generation, results),
            run_tx,
            (message_tx, message_rx),
            detail_analysis_worker,
        ))
    }

    fn start_saved_view(
        entry: FinalizedContestEntry,
        generation: RunGeneration,
        results: RunResults,
        run_tx: mpsc::Sender<crate::tui::message::RunWorkerCommand>,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let view = results.attach(tx.clone())?;
        let mut session = Self::with_view_workers(
            entry.0,
            None,
            (generation, results),
            run_tx,
            (tx, rx),
            DetailAnalysisWorker::start()?,
        );
        session.initial_run_view = Some(view);
        Ok(session)
    }

    fn with_view_workers(
        entry: PreparedContestEntry,
        watcher_thread: Option<WatcherThread>,
        (run_generation, results): (RunGeneration, RunResults),
        run_tx: mpsc::Sender<crate::tui::message::RunWorkerCommand>,
        (message_tx, message_rx): (mpsc::Sender<Message>, mpsc::Receiver<Message>),
        mut detail_analysis_worker: DetailAnalysisWorker,
    ) -> Self {
        let detail_analysis_tx = detail_analysis_worker.request_sender();
        let detail_analysis_rx = detail_analysis_worker.take_result_receiver();
        Self {
            workspace_watched: watcher_thread.is_none(),
            watcher_thread,
            detail_analysis_worker: Some(detail_analysis_worker),
            run_generation,
            results,
            initial_run_view: None,
            message_tx,
            environment: entry.environment,
            input: entry.input,
            message_rx,
            run_tx,
            detail_analysis_tx,
            detail_analysis_rx,
            #[cfg(test)]
            shutdown_probe: None,
        }
    }

    #[cfg(test)]
    fn start(
        input: PreparedWatchInput,
        runner_config: &RunnerConfig,
        runs: &WorkspaceRuns,
    ) -> io::Result<Self> {
        let config = Config {
            runner: runner_config.clone(),
            ..Config::default()
        };
        Self::start_entry_for_test(
            PreparedContestEntry {
                input,
                environment: ContestEnvironment::new(config),
            },
            runs,
        )
    }

    #[cfg(test)]
    fn start_entry_for_test(entry: PreparedContestEntry, runs: &WorkspaceRuns) -> io::Result<Self> {
        let app_context = AppContext::Standalone {
            launch_root: entry.input.destination.clone(),
        };
        Self::start_entry(entry, &app_context, runs)
    }

    #[cfg(test)]
    fn start_with_hook(
        input: PreparedWatchInput,
        runner_config: &RunnerConfig,
        runs: &WorkspaceRuns,
        after_stage: impl FnMut(SessionStartStage) -> io::Result<()>,
    ) -> io::Result<Self> {
        let config = Config {
            runner: runner_config.clone(),
            ..Config::default()
        };
        let app_context = AppContext::Standalone {
            launch_root: input.destination.clone(),
        };
        Self::start_entry_with_hook(
            PreparedContestEntry {
                input,
                environment: ContestEnvironment::new(config),
            },
            &app_context,
            runs,
            after_stage,
        )
    }

    fn channels(&self) -> crate::tui::SessionChannels<'_> {
        crate::tui::SessionChannels::new(
            &self.message_rx,
            &self.run_tx,
            &self.detail_analysis_tx,
            &self.detail_analysis_rx,
        )
    }

    fn run_frontend<R>(
        &mut self,
        terminal: &mut crate::tui::TerminaSession,
        app_context: &AppContext,
        preferences: &mut crate::tui::FrontendPreferences,
        submissions: &mut crate::tui::SubmissionHub,
        frontend: crate::tui::SessionFrontend<R>,
    ) -> io::Result<crate::tui::SessionExit>
    where
        R: FnMut(&str) -> crate::tui::ContestSwitchResolution,
    {
        let view = match self.initial_run_view.take() {
            Some(view) => view,
            None => self.results.attach(self.message_tx.clone())?,
        };
        let sample_counts = std::mem::take(&mut self.input.sample_counts);
        let stress_cases = std::mem::take(&mut self.input.stress_cases);
        let stress_load_errors = std::mem::take(&mut self.input.stress_load_errors);
        let user_inputs = std::mem::take(&mut self.input.user_inputs);
        let channels = self.channels();
        let runtime = crate::tui::SessionRuntime::new(
            &self.input.destination,
            &self.environment.config,
            Arc::clone(&self.environment.auth),
            &self.input.contest,
            sample_counts,
            stress_cases,
            stress_load_errors,
            user_inputs,
            crate::tui::SessionExecution::new(
                channels,
                submissions,
                self.run_generation.clone(),
                view,
            ),
        );
        crate::tui::run(terminal, app_context, preferences, runtime, frontend)
    }

    fn request_stop(&self) {
        if let Some(watcher) = self.watcher_thread.as_ref() {
            watcher.request_stop();
        }
        if let Some(worker) = self.detail_analysis_worker.as_ref() {
            worker.request_stop();
        }
    }

    #[cfg(test)]
    fn set_shutdown_probe(&mut self, probe: Arc<AtomicUsize>) {
        self.shutdown_probe = Some(probe);
    }

    fn shutdown(mut self) -> io::Result<()> {
        #[cfg(test)]
        if let Some(probe) = self.shutdown_probe.take() {
            probe.fetch_add(1, Ordering::Relaxed);
        }
        self.request_stop();
        // Keep the view's channel endpoints until both view-owned workers have joined.
        combine_primary_and_cleanup_results(
            Ok(()),
            [
                (
                    "filesystem watcher shutdown",
                    self.watcher_thread
                        .take()
                        .map_or(Ok(()), WatcherThread::stop),
                ),
                (
                    "detail analysis worker shutdown",
                    self.detail_analysis_worker
                        .take()
                        .map_or(Ok(()), DetailAnalysisWorker::stop_and_join),
                ),
            ],
        )
    }
}

impl Drop for ContestSession {
    fn drop(&mut self) {
        self.request_stop();
    }
}

type LoadedWatchInput = (
    Contest,
    Vec<usize>,
    Vec<Option<crate::model::Sample>>,
    Vec<Option<String>>,
    Vec<UserInputState>,
);
type LoadedWatchData = (
    Vec<usize>,
    Vec<Option<crate::model::Sample>>,
    Vec<Option<String>>,
    Vec<UserInputState>,
);

#[cfg(test)]
fn load_watch_input(
    destination: &Path,
    expected_contest_id: Option<&str>,
) -> io::Result<LoadedWatchInput> {
    load_watch_input_checked(destination, expected_contest_id, None)
}

fn load_watch_input_checked(
    destination: &Path,
    expected_contest_id: Option<&str>,
    checked: Option<Vec<Problem>>,
) -> io::Result<LoadedWatchInput> {
    workspace::validate_workspace_marker(destination)?;

    let contest = workspace::load_metadata(destination)?;
    workspace::validate_contest_paths(&contest)?;
    if let Some(contest_id) = expected_contest_id {
        workspace::validate_contest_identity(&contest, contest_id)?;
    }

    let (sample_counts, stress_cases, stress_load_errors, user_inputs) =
        load_watch_data(destination, &contest, checked)?;

    Ok((
        contest,
        sample_counts,
        stress_cases,
        stress_load_errors,
        user_inputs,
    ))
}

/// The sample counts of a view, from one contest-level sample check. A check that this
/// preparation made just before, of the same problems, is not repeated.
fn load_watch_sample_counts(
    destination: &Path,
    contest: &Contest,
    checked: Option<Vec<Problem>>,
) -> io::Result<Vec<usize>> {
    let counts = || {
        contest
            .problems
            .iter()
            .map(|problem| problem.sample_count)
            .collect()
    };
    if checked.as_deref() == Some(contest.problems.as_slice()) {
        return Ok(counts());
    }
    match workspace::check_contest_samples(destination, contest)? {
        TestsHealth::Healthy => Ok(counts()),
        TestsHealth::Broken => {
            // Report the first problem whose samples do not load, as before the shared check.
            for problem in &contest.problems {
                workspace::load_verified_samples(destination, problem)?;
            }
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "contest samples changed while loading the contest; reopen it",
            ))
        }
    }
}

fn load_watch_data(
    destination: &Path,
    contest: &Contest,
    checked: Option<Vec<Problem>>,
) -> io::Result<LoadedWatchData> {
    let sample_counts = load_watch_sample_counts(destination, contest, checked)?;
    let mut stress_cases = Vec::with_capacity(contest.problems.len());
    let mut stress_load_errors = Vec::with_capacity(contest.problems.len());
    // A contest-wide failure (`is_unscoped_load_error`) rejects the whole preparation.
    let loaded = crate::stress::load_saved_cases_for_view(destination, contest)?;
    for (problem, loaded) in contest.problems.iter().zip(loaded) {
        match loaded {
            Ok(case) => {
                stress_cases.push(case);
                stress_load_errors.push(None);
            }
            Err(error) => {
                stress_cases.push(None);
                stress_load_errors.push(Some(format!(
                    "Saved Stress case for problem {} needs recovery check at .atc/stress/{}: {error}",
                    problem.index, problem.index
                )));
            }
        }
    }
    let user_inputs = contest
        .problems
        .iter()
        .map(
            |problem| match crate::user_input::load_user_inputs(destination, &problem.index) {
                Ok(inputs) => UserInputState::loaded(
                    inputs
                        .into_iter()
                        .map(|input| PersistedUserInputState {
                            id: input.id,
                            content: input.content,
                        })
                        .collect(),
                ),
                Err(error) => UserInputState::load_error(format!(
                    "failed to load User Inputs for problem {}: {error}",
                    problem.index
                )),
            },
        )
        .collect();

    Ok((sample_counts, stress_cases, stress_load_errors, user_inputs))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::language::Language;
    use crate::model::{Problem, Sample};
    use crate::tui::message::{RunKind, RunRequest, RunWorkerCommand, TestEvent};

    fn configured_auth() -> Arc<SessionAuth> {
        SessionAuth::configured_for_test("REVEL_SESSION=watch-tui-test-credential")
    }

    fn configured_snapshot() -> Arc<AuthSnapshot> {
        AuthSnapshot::configured_for_test("REVEL_SESSION=watch-tui-test-credential")
    }

    #[derive(Default)]
    struct RootLifetimeSpy {
        submission_stop: usize,
        submission_shutdown: usize,
        terminal_restore: usize,
    }

    impl RootLifetimeOperations for RootLifetimeSpy {
        fn request_stop_submissions(&mut self) {
            self.submission_stop += 1;
        }

        fn shutdown_submissions(&mut self) -> io::Result<()> {
            self.submission_shutdown += 1;
            Ok(())
        }

        fn restore_terminal(&mut self) -> io::Result<()> {
            self.terminal_restore += 1;
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct RootApplicationProbe {
        events: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
        terminal_starts: std::rc::Rc<std::cell::Cell<usize>>,
        terminal_restores: std::rc::Rc<std::cell::Cell<usize>>,
        submission_stops: std::rc::Rc<std::cell::Cell<usize>>,
        submission_shutdowns: std::rc::Rc<std::cell::Cell<usize>>,
        contest_frontend_dispatches: std::rc::Rc<std::cell::Cell<usize>>,
        home_draws: std::rc::Rc<std::cell::Cell<usize>>,
        home_reads: std::rc::Rc<std::cell::Cell<usize>>,
    }

    struct SubmissionLifetimeSpy {
        hub: crate::tui::SubmissionHub,
        probe: RootApplicationProbe,
    }

    impl WorkspaceSubmissionLifetime for SubmissionLifetimeSpy {
        fn hub(&mut self) -> &mut crate::tui::SubmissionHub {
            &mut self.hub
        }

        fn request_stop(&mut self) {
            self.probe.events.borrow_mut().push("submission stop");
            self.probe
                .submission_stops
                .set(self.probe.submission_stops.get() + 1);
            self.hub.request_stop();
        }

        fn shutdown(&mut self) -> io::Result<()> {
            self.probe.events.borrow_mut().push("submission shutdown");
            self.probe
                .submission_shutdowns
                .set(self.probe.submission_shutdowns.get() + 1);
            self.hub.shutdown()
        }
    }

    struct RootTerminalSpy {
        home_quit_available: bool,
        expect_standalone_contest: bool,
        probe: RootApplicationProbe,
    }

    #[derive(Clone, Default)]
    struct BareApplicationProbe {
        terminal_starts: std::rc::Rc<std::cell::Cell<usize>>,
        terminal_restores: std::rc::Rc<std::cell::Cell<usize>>,
        global_draws: std::rc::Rc<std::cell::Cell<usize>>,
        global_reads: std::rc::Rc<std::cell::Cell<usize>>,
        workspace_draws: std::rc::Rc<std::cell::Cell<usize>>,
        workspace_reads: std::rc::Rc<std::cell::Cell<usize>>,
        contest_frontend_dispatches: std::rc::Rc<std::cell::Cell<usize>>,
        rendered_global_frames: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
        rendered_workspace_frames: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
        folder_steps: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    }

    use crate::tui::folder_selection::{
        FolderDialogFailure, FolderDialogResult, FolderPicker, FolderSelection,
        FolderSelectionRequest, select_folder_with,
    };

    struct MockFolderPicker(Option<FolderDialogResult>);

    impl FolderPicker for MockFolderPicker {
        fn pick_folder(&mut self, initial_dir: Option<&Path>) -> FolderDialogResult {
            assert!(initial_dir.is_some_and(Path::is_absolute));
            self.0
                .take()
                .expect("mock folder dialog ran more than once")
        }
    }

    struct BareTerminalSpy {
        batches: VecDeque<VecDeque<crate::tui::TerminalEvent>>,
        active_batch: VecDeque<crate::tui::TerminalEvent>,
        width: u16,
        height: u16,
        discard_error: bool,
        folder_dialog: Option<FolderDialogResult>,
        resume_error: bool,
        workspace_draw_error: bool,
        before_global_input: Option<Box<dyn FnOnce()>>,
        before_workspace_draw: Option<Box<dyn FnOnce()>>,
        probe: BareApplicationProbe,
    }

    struct RepairingWorkspaceHomeTerminal {
        events: VecDeque<crate::tui::TerminalEvent>,
        marker: PathBuf,
        repaired_contents: String,
        first_confirmation_seen: bool,
        repair_launches: usize,
        rendered_invalid_workspace: bool,
    }

    impl RepairingWorkspaceHomeTerminal {
        fn new(marker: PathBuf, contest_id: &str, repaired_contents: &str) -> Self {
            let mut events = VecDeque::from([crate::tui::test_key_press('c')]);
            events.extend(contest_id.chars().map(crate::tui::test_key_press));
            events.push_back(crate::tui::test_key_enter());
            Self {
                events,
                marker,
                repaired_contents: repaired_contents.to_string(),
                first_confirmation_seen: false,
                repair_launches: 0,
                rendered_invalid_workspace: false,
            }
        }
    }

    impl crate::tui::HomeTerminal for RepairingWorkspaceHomeTerminal {
        fn draw_home(&mut self, render: &mut dyn FnMut(&mut ratatui::Frame<'_>)) -> io::Result<()> {
            let rendered = BareTerminalSpy::render_to_text(100, 30, render)?;
            if self.first_confirmation_seen
                && !self.rendered_invalid_workspace
                && rendered.contains("failed to parse workspace config")
            {
                self.rendered_invalid_workspace = true;
                self.events.push_back(crate::tui::test_key_escape());
                self.events.push_back(crate::tui::test_key_press('w'));
            }
            Ok(())
        }

        fn finish_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn note_home_resize(&mut self) {}

        fn poll_home(&mut self, _wait: Duration) -> io::Result<bool> {
            if self.events.is_empty() {
                std::thread::yield_now();
            }
            Ok(!self.events.is_empty())
        }

        fn read_home(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            let event = self
                .events
                .pop_front()
                .ok_or_else(|| io::Error::other("repair Home input is empty"))?;
            if event == crate::tui::test_key_enter() && !self.first_confirmation_seen {
                self.first_confirmation_seen = true;
            }
            Ok(event)
        }

        fn resolve_home_editor(
            &mut self,
            _config: &Config,
        ) -> Result<crate::editor::ResolvedEditor, String> {
            Ok(crate::editor::ResolvedEditor {
                program: "test-editor".into(),
                args: Vec::new(),
                mode: crate::editor::EditorLaunchMode::External,
                source: crate::editor::EditorSource::EditorEnv,
            })
        }

        fn launch_home_editor(
            &mut self,
            _config: &Config,
            _editor: &crate::editor::ResolvedEditor,
            target: &Path,
        ) -> io::Result<crate::tui::HomeEditorOutcome> {
            assert_eq!(target, self.marker);
            std::fs::write(&self.marker, &self.repaired_contents)?;
            self.repair_launches += 1;
            self.events.push_back(crate::tui::test_key_press('c'));
            self.events
                .extend("abc466".chars().map(crate::tui::test_key_press));
            self.events.push_back(crate::tui::test_key_enter());
            Ok(crate::tui::HomeEditorOutcome {
                result: crate::tui::HomeEditorResult::Launched,
                discard_input_batch: false,
            })
        }
    }

    impl BareTerminalSpy {
        fn new(
            batches: impl IntoIterator<Item = Vec<crate::tui::TerminalEvent>>,
            probe: BareApplicationProbe,
        ) -> Self {
            Self::new_at_size(100, 30, batches, probe)
        }

        fn new_at_size(
            width: u16,
            height: u16,
            batches: impl IntoIterator<Item = Vec<crate::tui::TerminalEvent>>,
            probe: BareApplicationProbe,
        ) -> Self {
            Self {
                batches: batches
                    .into_iter()
                    .map(VecDeque::from)
                    .collect::<VecDeque<_>>(),
                active_batch: VecDeque::new(),
                width,
                height,
                discard_error: false,
                folder_dialog: None,
                resume_error: false,
                workspace_draw_error: false,
                before_global_input: None,
                before_workspace_draw: None,
                probe,
            }
        }

        fn with_discard_error(mut self) -> Self {
            self.discard_error = true;
            self
        }

        fn poll_script(&mut self, wait: Duration) -> io::Result<bool> {
            if !self.active_batch.is_empty() {
                return Ok(true);
            }
            if wait == Duration::ZERO {
                return Ok(false);
            }
            let Some(batch) = self.batches.pop_front() else {
                return Err(io::Error::other("scripted terminal input exhausted"));
            };
            self.active_batch = batch;
            Ok(!self.active_batch.is_empty())
        }

        fn read_script(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            self.active_batch
                .pop_front()
                .ok_or_else(|| io::Error::other("scripted terminal batch is empty"))
        }

        fn render_to_text(
            width: u16,
            height: u16,
            render: &mut dyn FnMut(&mut ratatui::Frame<'_>),
        ) -> io::Result<String> {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| render(frame)).unwrap();
            Ok(terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect())
        }
    }

    impl RootTerminalLifetime for BareTerminalSpy {
        fn mouse_mode_label(&self) -> &'static str {
            "test"
        }

        fn mouse_trace_line(&self) -> Option<String> {
            None
        }

        fn restore(&mut self) -> io::Result<()> {
            self.probe
                .terminal_restores
                .set(self.probe.terminal_restores.get() + 1);
            Ok(())
        }
    }

    impl crate::tui::GlobalHomeTerminal for BareTerminalSpy {
        fn draw_global_home(
            &mut self,
            render: &mut dyn FnMut(&mut ratatui::Frame<'_>),
        ) -> io::Result<()> {
            let rendered = Self::render_to_text(self.width, self.height, render)?;
            if rendered.contains("Workspace Open Failed")
                || rendered.contains("Workspace Initialization Failed")
                || rendered.contains("Workspace Initialized, Open Failed")
            {
                assert_eq!(
                    self.probe.terminal_restores.get(),
                    0,
                    "an open failure must keep the application terminal live"
                );
            }
            self.probe
                .rendered_global_frames
                .borrow_mut()
                .push(rendered);
            self.probe
                .global_draws
                .set(self.probe.global_draws.get() + 1);
            Ok(())
        }

        fn finish_global_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn note_global_home_resize(&mut self) {}

        fn poll_global_home(&mut self, wait: Duration) -> io::Result<bool> {
            if wait != Duration::ZERO
                && let Some(action) = self.before_global_input.take()
            {
                action();
            }
            self.poll_script(wait)
        }

        fn read_global_home(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            self.probe
                .global_reads
                .set(self.probe.global_reads.get() + 1);
            self.read_script()
        }

        fn select_global_home_folder(
            &mut self,
            request: FolderSelectionRequest<'_>,
        ) -> io::Result<FolderSelection> {
            let FolderSelectionRequest::SystemDialog { initial_dir, .. } = request else {
                panic!("expected system dialog request");
            };
            let mut picker = MockFolderPicker(self.folder_dialog.take());
            select_folder_with(
                self,
                FolderSelectionRequest::SystemDialog {
                    picker: &mut picker,
                    initial_dir,
                },
                |terminal| {
                    assert!(
                        terminal.active_batch.is_empty(),
                        "drain input before suspension"
                    );
                    terminal.probe.folder_steps.borrow_mut().push("suspend");
                    Ok(())
                },
                |terminal| {
                    terminal.probe.folder_steps.borrow_mut().push("resume");
                    if terminal.resume_error {
                        return Err(io::Error::other("scripted folder dialog resume failed"));
                    }
                    Ok(())
                },
            )
        }

        fn discard_global_home_input_batch(&mut self) -> io::Result<()> {
            if self.discard_error {
                return Err(io::Error::other("scripted input discard failed"));
            }
            for _ in 0..256 {
                if !self.poll_script(Duration::ZERO)? {
                    break;
                }
                self.probe
                    .global_reads
                    .set(self.probe.global_reads.get() + 1);
                let _ = self.read_script()?;
            }
            Ok(())
        }
    }

    impl crate::tui::HomeTerminal for BareTerminalSpy {
        fn draw_home(&mut self, render: &mut dyn FnMut(&mut ratatui::Frame<'_>)) -> io::Result<()> {
            if let Some(action) = self.before_workspace_draw.take() {
                action();
            }
            if self.workspace_draw_error {
                return Err(io::Error::other("scripted Workspace Home draw failed"));
            }
            let rendered = Self::render_to_text(self.width, self.height, render)?;
            self.probe
                .rendered_workspace_frames
                .borrow_mut()
                .push(rendered);
            self.probe
                .workspace_draws
                .set(self.probe.workspace_draws.get() + 1);
            Ok(())
        }

        fn finish_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn note_home_resize(&mut self) {}

        fn poll_home(&mut self, wait: Duration) -> io::Result<bool> {
            self.poll_script(wait)
        }

        fn read_home(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            self.probe
                .workspace_reads
                .set(self.probe.workspace_reads.get() + 1);
            self.read_script()
        }
    }

    impl WorkspaceTerminal for BareTerminalSpy {
        fn run_contest_frontend<R>(
            &mut self,
            _session: &mut ContestSession,
            _app_context: &AppContext,
            _preferences: &mut crate::tui::FrontendPreferences,
            _submissions: &mut crate::tui::SubmissionHub,
            _frontend: crate::tui::SessionFrontend<R>,
        ) -> io::Result<crate::tui::SessionExit>
        where
            R: FnMut(&str) -> crate::tui::ContestSwitchResolution,
        {
            self.probe
                .contest_frontend_dispatches
                .set(self.probe.contest_frontend_dispatches.get() + 1);
            Ok(crate::tui::SessionExit::Quit)
        }
    }

    impl RootTerminalLifetime for RootTerminalSpy {
        fn mouse_mode_label(&self) -> &'static str {
            "test"
        }

        fn mouse_trace_line(&self) -> Option<String> {
            None
        }

        fn restore(&mut self) -> io::Result<()> {
            self.probe.events.borrow_mut().push("terminal restore");
            self.probe
                .terminal_restores
                .set(self.probe.terminal_restores.get() + 1);
            Ok(())
        }
    }

    impl crate::tui::HomeTerminal for RootTerminalSpy {
        fn draw_home(
            &mut self,
            _render: &mut dyn FnMut(&mut ratatui::Frame<'_>),
        ) -> io::Result<()> {
            self.probe.home_draws.set(self.probe.home_draws.get() + 1);
            Ok(())
        }

        fn finish_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn note_home_resize(&mut self) {}

        fn poll_home(&mut self, _wait: Duration) -> io::Result<bool> {
            Ok(self.home_quit_available)
        }

        fn read_home(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            if !self.home_quit_available {
                return Err(io::Error::other("scripted Home input exhausted"));
            }
            self.home_quit_available = false;
            self.probe.home_reads.set(self.probe.home_reads.get() + 1);
            Ok(crate::tui::test_key_press('q'))
        }
    }

    impl crate::tui::GlobalHomeTerminal for RootTerminalSpy {
        fn draw_global_home(
            &mut self,
            _render: &mut dyn FnMut(&mut ratatui::Frame<'_>),
        ) -> io::Result<()> {
            Err(io::Error::other(
                "Workspace startup must not draw Global Home",
            ))
        }

        fn finish_global_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn note_global_home_resize(&mut self) {}

        fn poll_global_home(&mut self, _wait: Duration) -> io::Result<bool> {
            Err(io::Error::other(
                "Workspace startup must not poll Global Home",
            ))
        }

        fn read_global_home(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            Err(io::Error::other(
                "Workspace startup must not read Global Home",
            ))
        }
    }

    impl WorkspaceTerminal for RootTerminalSpy {
        fn run_contest_frontend<R>(
            &mut self,
            session: &mut ContestSession,
            app_context: &AppContext,
            _preferences: &mut crate::tui::FrontendPreferences,
            _submissions: &mut crate::tui::SubmissionHub,
            _frontend: crate::tui::SessionFrontend<R>,
        ) -> io::Result<crate::tui::SessionExit>
        where
            R: FnMut(&str) -> crate::tui::ContestSwitchResolution,
        {
            if self.expect_standalone_contest {
                assert!(matches!(app_context, AppContext::Standalone { .. }));
                assert_eq!(session.input.contest.contest_id, "abc123");
            }
            self.probe
                .contest_frontend_dispatches
                .set(self.probe.contest_frontend_dispatches.get() + 1);
            Ok(crate::tui::SessionExit::Quit)
        }
    }

    struct SavedViewTerminal {
        root: PathBuf,
        receipts: crate::commands::workspace_watch::SaveReceipts,
        visits: Vec<crate::tui::message::RunScope>,
    }

    impl SavedViewTerminal {
        #[track_caller]
        fn wait<T>(stage: &str, mut read: impl FnMut() -> Option<T>) -> T {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            loop {
                if let Some(value) = read() {
                    return value;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "saved Workspace view did not settle while {stage}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }

        fn save(&self, relative: &str) {
            let before = self.receipts.accepted_sequence();
            std::fs::write(self.root.join(relative), "/* saved source */\n").unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while self.receipts.latest_after(before).0.is_none() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{relative} was not admitted as a notification: {}",
                    self.receipts.describe_for_test()
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl RootTerminalLifetime for SavedViewTerminal {
        fn mouse_mode_label(&self) -> &'static str {
            "test"
        }
        fn mouse_trace_line(&self) -> Option<String> {
            None
        }
        fn restore(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl crate::tui::HomeTerminal for SavedViewTerminal {
        fn draw_home(
            &mut self,
            _render: &mut dyn FnMut(&mut ratatui::Frame<'_>),
        ) -> io::Result<()> {
            panic!("the saved view must not return to Workspace Home")
        }
        fn finish_home_redraw(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn note_home_resize(&mut self) {}
        fn poll_home(&mut self, _wait: Duration) -> io::Result<bool> {
            Ok(false)
        }
        fn read_home(&mut self) -> io::Result<crate::tui::TerminalEvent> {
            panic!("unexpected Home input")
        }
    }

    impl WorkspaceTerminal for SavedViewTerminal {
        fn run_contest_frontend<R>(
            &mut self,
            session: &mut ContestSession,
            _app_context: &AppContext,
            _preferences: &mut crate::tui::FrontendPreferences,
            _submissions: &mut crate::tui::SubmissionHub,
            mut frontend: crate::tui::SessionFrontend<R>,
        ) -> io::Result<crate::tui::SessionExit>
        where
            R: FnMut(&str) -> crate::tui::ContestSwitchResolution,
        {
            use crate::tui::app::{RunPhase, WatchApp};
            use crate::tui::poll_saved_view;
            let mut view = frontend
                .take_saved_view()
                .expect("enabled Workspace has saved navigation");
            let mut app = WatchApp::new_with_run_generation(
                &session.input.contest,
                session.run_generation.clone(),
                session.input.sample_counts.clone(),
                session.input.stress_cases.clone(),
                session.input.user_inputs.clone(),
            )?;
            app.attach_run_view(match session.initial_run_view.take() {
                Some(view) => view,
                None => session.results.attach(session.message_tx.clone())?,
            })?;
            view.initialize(&mut app, &session.input.destination);
            self.visits.push(session.run_generation.scope().clone());

            let events = std::collections::VecDeque::new();
            match self.visits.len() {
                1 => {
                    assert_eq!(app.contest_id(), "abc481");
                    self.save("abc481/B.py");
                    Self::wait("selecting the saved problem in the current view", || {
                        let (_, switching) = poll_saved_view(
                            &mut view,
                            &mut app,
                            &session.input.destination,
                            &events,
                            false,
                        );
                        assert!(
                            !switching,
                            "a save in the current generation only selects its problem"
                        );
                        (app.current_problem().unwrap().index == "B").then_some(())
                    });
                    assert_eq!(app.current_source_language(), Some(Language::Python));

                    self.save("abc482/D.py");
                    self.save("abc483/C.cpp");
                    assert!(
                        !poll_saved_view(
                            &mut view,
                            &mut app,
                            &session.input.destination,
                            &events,
                            true
                        )
                        .1
                    );
                    assert_eq!(app.contest_id(), "abc481");
                }
                2 => {
                    assert_eq!(app.contest_id(), "abc483");
                    assert_eq!(app.current_problem().unwrap().index, "C");
                    assert_eq!(app.current_source_language(), Some(Language::Cpp));
                    Self::wait("running the saved C++ source", || {
                        app.apply_execution_updates();
                        (app.current_problem().unwrap().run.phase == RunPhase::NoSamples)
                            .then_some(())
                    });
                    app.toggle_debug();
                    assert!(app.debug_enabled());
                    assert!(!app.current_problem().unwrap().run.debug);
                    assert_eq!(app.current_problem().unwrap().run.id, Some(1));
                    self.save("abc481/A.py");
                }
                3 => {
                    assert_eq!(app.contest_id(), "abc481");
                    assert_eq!(self.visits[0], self.visits[2]);
                    assert_eq!(app.current_problem().unwrap().index, "A");
                    assert_eq!(
                        app.problems()[1].run.id,
                        Some(1),
                        "earlier result was restored"
                    );
                    assert_eq!(app.problems()[1].run.phase, RunPhase::NoSamples);
                    assert!(
                        !poll_saved_view(
                            &mut view,
                            &mut app,
                            &session.input.destination,
                            &events,
                            false
                        )
                        .1
                    );
                    return Ok(crate::tui::SessionExit::Quit);
                }
                _ => panic!("an extra view was opened"),
            }
            Self::wait("switching to the saved contest", || {
                poll_saved_view(
                    &mut view,
                    &mut app,
                    &session.input.destination,
                    &events,
                    false,
                )
                .1
                .then_some(())
            });
            Ok(crate::tui::SessionExit::DisplaySavedContest)
        }
    }

    #[test]
    fn actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let context = AppContext::from_launch_root(root.path()).unwrap();
        for (id, index) in [("abc481", "B"), ("abc482", "D"), ("abc483", "C")] {
            workspace::save_metadata(
                &root.path().join(id),
                &Contest {
                    contest_id: id.into(),
                    problems: vec![problem_for(id, "A"), problem_for(id, index)],
                },
            )
            .unwrap();
        }
        let runs = WorkspaceRuns::default();
        let config_path = root.path().join("global-config.toml");
        std::fs::write(&config_path, "[watch]\ncross_contest = true\n").unwrap();
        let config = Config::load_from(&config_path).unwrap();
        let input = PreparedWatchInput::load(&root.path().join("abc481"), Some("abc481")).unwrap();
        let session = ContestSession::start_entry(
            PreparedContestEntry {
                input,
                environment: ContestEnvironment::new(config),
            },
            &context,
            &runs,
        )
        .unwrap();
        let receipts = runs.workspace_watcher.borrow().as_ref().unwrap().saves();
        // Saves below are real notifications. Start them only after the initial fingerprint
        // pass, which does not switch views, can no longer admit them first.
        runs.workspace_watcher
            .borrow()
            .as_ref()
            .unwrap()
            .settle_native_for_test(root.path())
            .unwrap();
        let worker = runs.worker().unwrap().clone();
        let mut terminal = SavedViewTerminal {
            root: root.path().to_path_buf(),
            receipts: receipts.clone(),
            visits: Vec::new(),
        };
        let mut runtime = WorkspaceRuntime::from_location(context, RootLocation::Contest(session));
        runtime.runs = runs;
        let exit = run_workspace_runtime(
            &mut runtime,
            &mut terminal,
            &mut crate::tui::FrontendPreferences::default(),
            || None,
        )
        .unwrap();
        assert!(matches!(exit, WorkspaceExit::Quit));
        assert_eq!(
            terminal
                .visits
                .iter()
                .map(|scope| scope.contest_id())
                .collect::<Vec<_>>(),
            ["abc481", "abc483", "abc481"]
        );
        assert!(Arc::ptr_eq(&worker, runtime.runs.worker().unwrap()));
        assert_eq!(receipts.accepted_sequence(), 4);
        assert_eq!(
            runtime
                .runs
                .workspace_watcher
                .borrow()
                .as_ref()
                .unwrap()
                .status()
                .indexed,
            3
        );
        drop(worker);
        runtime.shutdown_active_contest().unwrap();
    }

    #[test]
    fn single_contest_sessions_keep_completed_results_for_large_contests() {
        use crate::tui::app::{RunPhase, WatchApp};

        for (contest_id, count, standalone) in
            [("typical90", 90, false), ("tessoku-book", 100, true)]
        {
            let root = tempfile::tempdir().unwrap();
            let destination = root.path().join(contest_id);
            let app_context = if standalone {
                AppContext::Standalone {
                    launch_root: destination.clone(),
                }
            } else {
                write_empty_workspace(root.path());
                AppContext::from_launch_root(root.path()).unwrap()
            };
            let contest = Contest {
                contest_id: contest_id.into(),
                problems: (1..=count)
                    .map(|number| problem_for(contest_id, &format!("P{number:03}")))
                    .collect(),
            };
            workspace::save_metadata(&destination, &contest).unwrap();
            for problem in &contest.problems {
                std::fs::write(destination.join(format!("{}.py", problem.index)), "pass\n")
                    .unwrap();
            }
            let mut runs = WorkspaceRuns::default();
            let mut config = Config::default();
            config.watch.cross_contest = standalone;
            let input = PreparedWatchInput::load(&destination, Some(contest_id)).unwrap();
            let session = ContestSession::start_entry(
                PreparedContestEntry {
                    input,
                    environment: ContestEnvironment::new(config),
                },
                &app_context,
                &runs,
            )
            .unwrap();
            assert!(!session.workspace_watched);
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
            for (index, problem) in contest.problems.iter().enumerate() {
                app.select_source(
                    index,
                    destination.join(format!("{}.py", problem.index)),
                    Language::Python,
                );
                session
                    .run_tx
                    .send(RunWorkerCommand::Run(app.queue_run(index).unwrap()))
                    .unwrap();
                SavedViewTerminal::wait("completing the sample run", || {
                    app.apply_execution_updates();
                    (app.problems()[index].run.phase == RunPhase::NoSamples).then_some(())
                });
            }
            assert!(
                app.problems()
                    .iter()
                    .all(|problem| problem.run.phase == RunPhase::NoSamples)
            );
            let results = session.results.clone();
            runs.retire_contest(session).unwrap();
            assert!(!results.is_registered());
            runs.shutdown().unwrap();
        }
    }

    fn switch_error(root: &Path, contest_id: &str) -> SwitchPreparationError {
        match PreparedWatchInput::resolve_for_switch(root, contest_id) {
            Ok(_) => panic!("contest switch unexpectedly succeeded"),
            Err(error) => error,
        }
    }

    fn save_healthy_contest(destination: &Path, contest_id: &str) {
        workspace::save_metadata(
            destination,
            &Contest {
                contest_id: contest_id.to_string(),
                problems: vec![problem_for(contest_id, "A")],
            },
        )
        .unwrap();
    }

    fn problem(index: &str) -> Problem {
        problem_for("contest", index)
    }

    fn problem_for(contest_id: &str, index: &str) -> Problem {
        let task_id = format!("{contest_id}_{}", index.to_ascii_lowercase());
        Problem {
            index: index.to_string(),
            title: format!("Problem {index}"),
            url: format!("https://atcoder.jp/contests/{contest_id}/tasks/{task_id}"),
            task_id,
            sample_count: 0,
        }
    }

    fn write_empty_workspace(root: &Path) {
        std::fs::write(
            root.join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
    }

    fn test_registry(base: &Path) -> RegistryStore {
        RegistryStore::new(
            crate::paths::RegistryLocation::from_platform_base(base.to_path_buf()).unwrap(),
        )
    }

    #[cfg(any(target_os = "macos", windows))]
    mod debugging;
    #[path = "launcher_tests.rs"]
    mod launcher;
    mod run_hold;

    fn run_scripted_bare_application(
        launch_root: &Path,
        batches: impl IntoIterator<Item = Vec<crate::tui::TerminalEvent>>,
        probe: &BareApplicationProbe,
    ) -> Result<AppLocation, AppError> {
        run_scripted_bare_application_at_size(100, 30, launch_root, batches, probe)
    }

    fn run_scripted_bare_application_at_size(
        width: u16,
        height: u16,
        launch_root: &Path,
        batches: impl IntoIterator<Item = Vec<crate::tui::TerminalEvent>>,
        probe: &BareApplicationProbe,
    ) -> Result<AppLocation, AppError> {
        let terminal = BareTerminalSpy::new_at_size(width, height, batches, probe.clone());
        let state = tempfile::tempdir().unwrap();
        let registry = test_registry(state.path());
        run_application_at_with(launch_root, |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application(&mut location, &mut preferences, Ok(&registry), || {
                probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                Ok(terminal)
            })?;
            Ok(location)
        })
    }

    fn wide_global_home_modal_path(path: &Path) -> String {
        crate::tui::global_home_prefixed_path_line_for_test("", path, 62)
    }

    fn paste(text: impl Into<String>) -> crate::tui::TerminalEvent {
        crate::tui::TerminalEvent::Paste(text.into())
    }

    #[test]
    fn exact_workspace_root_dispatches_home_after_validation() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let started = std::cell::Cell::new(false);

        let context = run_application_at_with(root.path(), |location| {
            started.set(true);
            let AppLocation::Workspace(runtime) = location else {
                panic!("an exact workspace must not pass through Global Home")
            };
            assert!(matches!(runtime.location, RootLocation::WorkspaceHome));
            Ok(runtime.app_context)
        })
        .unwrap();

        assert!(started.get());
        assert_eq!(
            context,
            AppContext::Workspace {
                root: root.path().to_path_buf()
            }
        );
    }

    #[test]
    fn production_bare_no_marker_runs_actual_global_home_and_restores_once() {
        let root = tempfile::tempdir().unwrap();
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application(
            root.path(),
            [vec![crate::tui::test_key_press('q')]],
            &probe,
        )
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("a no-marker bare launch must remain at Global Home")
        };
        assert_eq!(state.explorer_root(), root.path());
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        assert!(probe.global_draws.get() > 0);
        assert!(probe.global_reads.get() > 0);
        assert_eq!(probe.workspace_draws.get(), 0);
        assert_eq!(probe.workspace_reads.get(), 0);
        assert_eq!(probe.contest_frontend_dispatches.get(), 0);
    }

    #[test]
    fn production_bare_exact_workspace_skips_global_home_and_runs_workspace_home() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application(
            root.path(),
            [vec![crate::tui::test_key_press('q')]],
            &probe,
        )
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("an exact workspace must start directly in Workspace Home")
        };
        assert_eq!(runtime.app_context.workspace_root(), Some(root.path()));
        assert!(matches!(runtime.location, RootLocation::WorkspaceHome));
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        assert_eq!(probe.global_draws.get(), 0);
        assert_eq!(probe.global_reads.get(), 0);
        assert!(probe.workspace_draws.get() > 0);
        assert!(probe.workspace_reads.get() > 0);
    }

    #[test]
    fn production_global_home_tree_navigation_opens_workspace_with_one_terminal_session() {
        let launch = tempfile::tempdir().unwrap();
        let workspace = launch.path().join("a-workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::create_dir(workspace.join("nested")).unwrap();
        std::fs::create_dir(launch.path().join("b-other")).unwrap();
        std::fs::write(launch.path().join("file.txt"), "ignored by Explorer").unwrap();
        write_empty_workspace(&workspace);
        let probe = BareApplicationProbe::default();
        let cwd_before = std::env::current_dir().unwrap();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('o')],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("the validated workspace must commit after Global Home")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(workspace.as_path())
        );
        assert!(matches!(runtime.location, RootLocation::WorkspaceHome));
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        assert!(probe.global_draws.get() > 0);
        assert!(probe.global_reads.get() >= 4);
        assert!(probe.workspace_draws.get() > 0);
        assert_eq!(probe.workspace_reads.get(), 1);
        assert_eq!(probe.contest_frontend_dispatches.get(), 0);
        assert_eq!(std::env::current_dir().unwrap(), cwd_before);
        assert!(
            probe
                .rendered_global_frames
                .borrow()
                .iter()
                .all(|frame| !frame.contains("Initialize Workspace"))
        );
    }

    #[test]
    fn successful_open_discards_later_keys_in_the_same_batch_but_next_batch_q_quits_workspace() {
        let launch = tempfile::tempdir().unwrap();
        let workspace = launch.path().join("a-workspace");
        std::fs::create_dir(&workspace).unwrap();
        write_empty_workspace(&workspace);
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        assert!(matches!(location, AppLocation::Workspace(_)));
        assert_eq!(probe.global_reads.get(), 5);
        assert_eq!(probe.workspace_reads.get(), 1);
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
    }

    #[test]
    fn go_to_path_key_then_same_batch_q_is_owned_by_the_path_modal() {
        let launch = tempfile::tempdir().unwrap();
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![
                    crate::tui::test_key_press('g'),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_escape()],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        assert!(matches!(location, AppLocation::GlobalHome(_)));
        assert_eq!(probe.global_reads.get(), 4);
        assert_eq!(probe.workspace_draws.get(), 0);
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        assert!(
            probe
                .rendered_global_frames
                .borrow()
                .iter()
                .any(|frame| frame.contains("Path: q")),
            "the same-batch q must be inserted into the active path input"
        );
    }

    #[test]
    fn production_wide_init_here_same_batch_opens_workspace_and_discards_later_key() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        std::fs::write(ordinary.join("keep.txt"), "untouched").unwrap();
        let probe = BareApplicationProbe::default();
        let cwd_before = std::env::current_dir().unwrap();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("confirmed initialization must open Workspace Home")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(ordinary.as_path())
        );
        assert!(matches!(runtime.location, RootLocation::WorkspaceHome));
        let reference = tempfile::tempdir().unwrap();
        workspace::initialize_workspace(reference.path()).unwrap();
        assert_eq!(
            std::fs::read(ordinary.join(".atc-workspace.toml")).unwrap(),
            std::fs::read(reference.path().join(".atc-workspace.toml")).unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(ordinary.join("keep.txt")).unwrap(),
            "untouched"
        );
        assert_eq!(probe.global_reads.get(), 6);
        assert_eq!(probe.workspace_reads.get(), 1);
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        let rendered = probe.rendered_global_frames.borrow().join("\n");
        assert!(rendered.contains("Initialize Workspace"));
        assert!(rendered.contains(&wide_global_home_modal_path(&ordinary)));
        assert_eq!(std::env::current_dir().unwrap(), cwd_before);
    }

    #[test]
    fn initialization_does_not_commit_workspace_when_batch_discard_fails() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
            ],
            probe.clone(),
        )
        .with_discard_error();

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            let error = run_bare_application(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
            )
            .unwrap_err();
            assert!(error.to_string().contains("scripted input discard failed"));
            Ok(location)
        })
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("discard failure must leave the workspace candidate uncommitted")
        };
        assert_eq!(state.explorer_selected_path(), ordinary);
        assert!(ordinary.join(".atc-workspace.toml").is_file());
        assert_eq!(probe.workspace_draws.get(), 0);
        assert_eq!(probe.terminal_restores.get(), 1);
    }

    #[test]
    fn production_wide_init_here_cancel_same_batch_preserves_selection_and_quits_globally() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_press('q'),
                ],
            ],
            &probe,
        )
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("cancelled initialization must retain Global Home")
        };
        assert_eq!(state.explorer_root(), launch.path());
        assert_eq!(state.explorer_selected_path(), ordinary);
        assert!(!ordinary.join(".atc-workspace.toml").exists());
        assert_eq!(probe.global_reads.get(), 7);
        assert_eq!(probe.workspace_draws.get(), 0);
        assert!(
            probe
                .rendered_global_frames
                .borrow()
                .iter()
                .any(|frame| frame.contains("Initialize Workspace"))
        );
    }

    #[test]
    fn production_narrow_init_here_opens_overlay_then_initializes_workspace() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application_at_size(
            61,
            24,
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("narrow confirmed initialization must open Workspace Home")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(ordinary.as_path())
        );
        assert!(ordinary.join(".atc-workspace.toml").is_file());
        assert_eq!(probe.global_reads.get(), 6);
        assert_eq!(probe.workspace_reads.get(), 1);
        let rendered = probe.rendered_global_frames.borrow().join("\n");
        assert!(rendered.contains("> Explorer"));
        assert!(rendered.contains("e Recent") && rendered.contains("o Open"));
        assert!(rendered.contains("Initialize Workspace"));
    }

    #[test]
    fn production_narrow_init_here_cancel_returns_to_overlay_and_same_batch_q_cannot_quit() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application_at_size(
            61,
            24,
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_press('q'),
                ],
                vec![
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_press('q'),
                ],
            ],
            &probe,
        )
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("narrow cancelled initialization must retain Global Home")
        };
        assert_eq!(state.explorer_selected_path(), ordinary);
        assert!(!ordinary.join(".atc-workspace.toml").exists());
        assert_eq!(probe.global_reads.get(), 8);
        assert_eq!(probe.workspace_draws.get(), 0);
    }

    #[test]
    fn malformed_marker_selected_in_launcher_guides_repair_via_direct_home() {
        let launch = tempfile::tempdir().unwrap();
        let invalid = launch.path().join("a-invalid");
        std::fs::create_dir(&invalid).unwrap();
        let marker = invalid.join(".atc-workspace.toml");
        std::fs::write(&marker, "invalid").unwrap();
        let probe = BareApplicationProbe::default();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![crate::tui::test_key_press('o')],
                vec![crate::tui::test_key_escape(), crate::tui::test_key_escape()],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        assert!(matches!(location, AppLocation::GlobalHome(_)));
        let rendered = probe.rendered_global_frames.borrow().join("\n");
        assert!(rendered.contains("Workspace Open Failed"));
        assert!(rendered.contains("Press w in Workspace Home"));
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "invalid");
        assert_eq!(probe.workspace_draws.get(), 0);
        assert_eq!(probe.terminal_restores.get(), 1);
    }

    #[test]
    fn workspace_home_open_has_no_global_config_dependency() {
        let launch = tempfile::tempdir().unwrap();
        let workspace = launch.path().join("a-workspace");
        std::fs::create_dir(&workspace).unwrap();
        write_empty_workspace(&workspace);
        let probe = BareApplicationProbe::default();
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('q')],
            ],
            probe.clone(),
        );

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application_with(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
                |path| open_workspace_runtime_with(path, crate::tui::SubmissionHub::new),
                workspace::initialize_workspace,
                &mut io::sink(),
            )?;
            Ok(location)
        })
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("Global Config must not be loaded while opening Workspace Home")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(workspace.as_path())
        );
        assert!(probe.workspace_draws.get() >= 1);
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
    }

    #[test]
    fn initialization_failure_same_batch_key_is_owned_by_error_and_keeps_global_home() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();
        let initialization_attempts = std::cell::Cell::new(0);
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_enter()],
                vec![
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_press('q'),
                ],
            ],
            probe.clone(),
        );

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application_with(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
                WorkspaceRuntime::open,
                |path| {
                    initialization_attempts.set(initialization_attempts.get() + 1);
                    std::fs::remove_dir(path)?;
                    workspace::initialize_workspace(path)
                },
                &mut io::sink(),
            )?;
            Ok(location)
        })
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("failed initialization must retain Global Home")
        };
        assert_eq!(state.explorer_selected_path(), ordinary);
        assert_eq!(state.initialize_workspace_target(), None);
        assert_eq!(initialization_attempts.get(), 1);
        assert_eq!(probe.global_reads.get(), 9);
        assert_eq!(probe.workspace_draws.get(), 0);
        let rendered = probe.rendered_global_frames.borrow().join("\n");
        assert!(rendered.contains("Workspace Initialization Failed"));
        assert!(rendered.contains("Could not initialize workspace"));
        assert!(rendered.contains("Initialize Workspace"));
    }

    #[test]
    fn initialized_workspace_open_has_no_global_config_dependency() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('q')],
            ],
            probe.clone(),
        );

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application_with(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
                |path| open_workspace_runtime_with(path, crate::tui::SubmissionHub::new),
                workspace::initialize_workspace,
                &mut io::sink(),
            )?;
            Ok(location)
        })
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("initialized Workspace Home must not require Global Config")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(ordinary.as_path())
        );
        assert!(ordinary.join(".atc-workspace.toml").is_file());
        assert!(probe.workspace_draws.get() >= 1);
    }

    #[test]
    fn valid_marker_created_during_confirmation_is_not_overwritten_and_opens_workspace() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let external_marker = b"version = 1\npaths = []\n# externally initialized\n";
        let probe = BareApplicationProbe::default();
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_press('q')],
            ],
            probe.clone(),
        );

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application_with(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
                WorkspaceRuntime::open,
                |path| {
                    std::fs::write(path.join(".atc-workspace.toml"), external_marker).unwrap();
                    let result = workspace::initialize_workspace(path)?;
                    assert!(matches!(
                        result,
                        workspace::WorkspaceInitialization::AlreadyInitialized(_)
                    ));
                    Ok(result)
                },
                &mut io::sink(),
            )?;
            Ok(location)
        })
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("an externally initialized workspace must open")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(ordinary.as_path())
        );
        assert_eq!(
            std::fs::read(ordinary.join(".atc-workspace.toml")).unwrap(),
            external_marker
        );
        assert_eq!(probe.global_reads.get(), 6);
        assert_eq!(probe.workspace_reads.get(), 1);
    }

    #[test]
    fn invalid_marker_created_during_confirmation_is_preserved_as_initialization_failure() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let invalid_marker = b"invalid external bytes";
        let probe = BareApplicationProbe::default();
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_enter()],
                vec![
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_press('q'),
                ],
            ],
            probe.clone(),
        );

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application_with(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
                WorkspaceRuntime::open,
                |path| {
                    std::fs::write(path.join(".atc-workspace.toml"), invalid_marker).unwrap();
                    workspace::initialize_workspace(path)
                },
                &mut io::sink(),
            )?;
            Ok(location)
        })
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("an invalid marker race must retain Global Home")
        };
        assert_eq!(state.explorer_selected_path(), ordinary);
        assert_eq!(
            std::fs::read(ordinary.join(".atc-workspace.toml")).unwrap(),
            invalid_marker
        );
        assert_eq!(probe.workspace_draws.get(), 0);
        let rendered = probe.rendered_global_frames.borrow().join("\n");
        assert!(rendered.contains("Workspace Initialization Failed"));
        assert!(rendered.contains("failed to parse workspace config"));
    }

    #[test]
    fn marker_removed_after_initialization_reopens_as_not_workspace_without_reproposal() {
        let launch = tempfile::tempdir().unwrap();
        let ordinary = launch.path().join("a-ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        let probe = BareApplicationProbe::default();
        let initialization_attempts = std::cell::Cell::new(0);
        let marker_created = std::cell::Cell::new(false);
        let marker_removed = std::cell::Cell::new(false);
        let terminal = BareTerminalSpy::new(
            [
                vec![crate::tui::test_key_press('b')],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('j')],
                vec![
                    crate::tui::test_key_press('o'),
                    crate::tui::test_key_enter(),
                    crate::tui::test_key_press('q'),
                ],
                vec![crate::tui::test_key_enter()],
                vec![
                    crate::tui::test_key_escape(),
                    crate::tui::test_key_press('q'),
                ],
            ],
            probe.clone(),
        );

        let location = run_application_at_with(launch.path(), |mut location| {
            let mut preferences = crate::tui::FrontendPreferences::default();
            run_bare_application_with(
                &mut location,
                &mut preferences,
                Err("Registry unavailable in this test"),
                || {
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(terminal)
                },
                WorkspaceRuntime::open,
                |path| {
                    initialization_attempts.set(initialization_attempts.get() + 1);
                    let outcome = workspace::initialize_workspace(path)?;
                    assert!(matches!(
                        &outcome,
                        workspace::WorkspaceInitialization::Created(_)
                    ));

                    let marker = path.join(".atc-workspace.toml");
                    marker_created.set(marker.is_file());
                    std::fs::remove_file(&marker)?;
                    marker_removed.set(!marker.exists());
                    Ok(outcome)
                },
                &mut io::sink(),
            )?;
            Ok(location)
        })
        .unwrap();

        let AppLocation::GlobalHome(state) = location else {
            panic!("post-initialization NotWorkspace must retain Global Home")
        };
        assert_eq!(state.initialize_workspace_target(), None);
        assert_eq!(initialization_attempts.get(), 1);
        assert!(marker_created.get());
        assert!(marker_removed.get());
        assert!(!ordinary.join(".atc-workspace.toml").exists());
        assert_eq!(probe.workspace_draws.get(), 0);
        assert_eq!(probe.workspace_reads.get(), 0);
        assert_eq!(probe.global_reads.get(), 9);
        let rendered = probe.rendered_global_frames.borrow().join("\n");
        assert!(rendered.contains("Workspace Initialized, Open Failed"));
        assert!(rendered.contains("Workspace initialized, but opening failed"));
        assert!(rendered.contains("Not an atc workspace"));
        assert_eq!(
            probe
                .rendered_global_frames
                .borrow()
                .iter()
                .filter(|frame| frame.contains("Initialize Workspace"))
                .count(),
            1,
            "the marker-removal race must not re-propose initialization"
        );
    }

    #[test]
    fn production_relative_go_to_path_rebases_then_open_uses_selection_without_changing_cwd() {
        let launch = tempfile::tempdir().unwrap();
        let workspace = launch.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        write_empty_workspace(&workspace);
        let probe = BareApplicationProbe::default();
        let cwd_before = std::env::current_dir().unwrap();

        let location = run_scripted_bare_application(
            launch.path(),
            [
                vec![crate::tui::test_key_press('g')],
                vec![paste("workspace")],
                vec![crate::tui::test_key_enter()],
                vec![crate::tui::test_key_press('o')],
                vec![crate::tui::test_key_press('q')],
            ],
            &probe,
        )
        .unwrap();

        let AppLocation::Workspace(runtime) = location else {
            panic!("a valid relative workspace must commit")
        };
        assert_eq!(
            runtime.app_context.workspace_root(),
            Some(workspace.as_path())
        );
        assert_eq!(std::env::current_dir().unwrap(), cwd_before);
    }

    #[test]
    fn workspace_open_boundary_does_not_load_config_before_constructing_runtime() {
        let workspace = tempfile::tempdir().unwrap();
        write_empty_workspace(workspace.path());
        let hub_creations = std::cell::Cell::new(0);

        let outcome = open_workspace_runtime_with(workspace.path(), || {
            hub_creations.set(hub_creations.get() + 1)
        })
        .unwrap();
        let WorkspaceOpenOutcome::Opened(runtime, _) = outcome else {
            panic!("a valid workspace marker must open a runtime")
        };

        assert_eq!(hub_creations.get(), 1);
        assert_eq!(runtime.app_context.workspace_root(), Some(workspace.path()));
        assert!(matches!(runtime.location, RootLocation::WorkspaceHome));
    }

    #[test]
    fn no_marker_open_is_typed_before_config_or_submission_hub_creation() {
        let selected = tempfile::tempdir().unwrap();
        let hub_creations = std::cell::Cell::new(0);

        let outcome = open_workspace_runtime_with(selected.path(), || {
            hub_creations.set(hub_creations.get() + 1)
        })
        .unwrap();

        assert!(matches!(outcome, WorkspaceOpenOutcome::NotWorkspace(_)));
        assert_eq!(hub_creations.get(), 0);
    }

    #[test]
    fn marker_type_failure_remains_an_error_before_runtime_construction() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".atc-workspace.toml")).unwrap();
        let error = match open_workspace_runtime_with(root.path(), || {
            panic!("invalid marker must not create a hub")
        }) {
            Ok(_) => panic!("an invalid marker type must fail"),
            Err(error) => error,
        };
        assert!(
            matches!(error, AppError::Io(ref error) if error.kind() == io::ErrorKind::InvalidInput)
        );
    }

    #[test]
    fn production_root_boundary_owns_one_terminal_around_workspace_home_and_cleanup() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let probe = RootApplicationProbe::default();

        run_application_at_with(root.path(), |location| {
            let AppLocation::Workspace(runtime) = location else {
                panic!("an exact workspace must not pass through Global Home")
            };
            let WorkspaceRuntime {
                app_context,
                submissions,
                location,
                runs,
            } = runtime;
            drop(submissions);
            let mut runtime = WorkspaceRuntime {
                app_context,
                submissions: SubmissionLifetimeSpy {
                    hub: crate::tui::SubmissionHub::new(),
                    probe: probe.clone(),
                },
                location,
                runs,
            };
            let mut preferences = crate::tui::FrontendPreferences::default();

            run_root_application(
                &mut runtime,
                &mut preferences,
                || {
                    probe.events.borrow_mut().push("terminal start");
                    probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                    Ok(RootTerminalSpy {
                        home_quit_available: true,
                        expect_standalone_contest: false,
                        probe: probe.clone(),
                    })
                },
                &mut io::sink(),
            )
        })
        .unwrap();

        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        assert_eq!(probe.submission_stops.get(), 1);
        assert_eq!(probe.submission_shutdowns.get(), 1);
        assert_eq!(probe.contest_frontend_dispatches.get(), 0);
        assert_eq!(probe.home_draws.get(), 1);
        assert_eq!(probe.home_reads.get(), 1);
        assert_eq!(
            *probe.events.borrow(),
            [
                "terminal start",
                "submission stop",
                "submission shutdown",
                "terminal restore"
            ]
        );
    }

    #[test]
    fn workspace_runtime_constructor_accepts_standalone_direct_contest() {
        let runs = WorkspaceRuns::default();
        let destination = tempfile::tempdir().unwrap();
        save_healthy_contest(destination.path(), "abc123");
        let input = PreparedWatchInput::load(destination.path(), Some("abc123")).unwrap();
        let session = ContestSession::start(input, &RunnerConfig::default(), &runs).unwrap();
        let context = AppContext::Standalone {
            launch_root: destination.path().to_path_buf(),
        };
        let mut runtime =
            WorkspaceRuntime::from_location(context.clone(), RootLocation::Contest(session));
        runtime.runs = runs;

        assert_eq!(runtime.app_context, context);
        assert!(matches!(runtime.location, RootLocation::Contest(_)));

        runtime.shutdown_active_contest().unwrap();
    }

    #[test]
    fn workspace_runtime_keeps_standalone_direct_contest_compatibility() {
        let runs = WorkspaceRuns::default();
        let destination = tempfile::tempdir().unwrap();
        save_healthy_contest(destination.path(), "abc123");
        let input = PreparedWatchInput::load(destination.path(), Some("abc123")).unwrap();
        let mut session = ContestSession::start(input, &RunnerConfig::default(), &runs).unwrap();
        let contest_shutdowns = Arc::new(AtomicUsize::new(0));
        session.set_shutdown_probe(Arc::clone(&contest_shutdowns));
        let context = AppContext::Standalone {
            launch_root: destination.path().to_path_buf(),
        };
        let probe = RootApplicationProbe::default();
        let mut runtime = WorkspaceRuntime {
            app_context: context.clone(),
            submissions: SubmissionLifetimeSpy {
                hub: crate::tui::SubmissionHub::new(),
                probe: probe.clone(),
            },
            location: RootLocation::Contest(session),
            runs,
        };
        let mut preferences = crate::tui::FrontendPreferences::default();

        assert_eq!(runtime.app_context, context);
        assert!(matches!(runtime.location, RootLocation::Contest(_)));
        run_root_application(
            &mut runtime,
            &mut preferences,
            || {
                probe.events.borrow_mut().push("terminal start");
                probe.terminal_starts.set(probe.terminal_starts.get() + 1);
                Ok(RootTerminalSpy {
                    home_quit_available: true,
                    expect_standalone_contest: true,
                    probe: probe.clone(),
                })
            },
            &mut io::sink(),
        )
        .unwrap();

        assert!(matches!(runtime.location, RootLocation::WorkspaceHome));
        assert_eq!(probe.home_draws.get(), 0);
        assert_eq!(probe.home_reads.get(), 0);
        assert_eq!(probe.contest_frontend_dispatches.get(), 1);
        assert_eq!(contest_shutdowns.load(Ordering::Relaxed), 1);
        assert_eq!(probe.terminal_starts.get(), 1);
        assert_eq!(probe.terminal_restores.get(), 1);
        assert_eq!(probe.submission_stops.get(), 1);
        assert_eq!(probe.submission_shutdowns.get(), 1);
    }

    #[test]
    fn missing_exact_workspace_dispatches_global_home_without_a_runtime() {
        let root = tempfile::tempdir().unwrap();
        let started = std::cell::Cell::new(false);

        run_application_at_with(root.path(), |location| {
            started.set(true);
            let AppLocation::GlobalHome(state) = location else {
                panic!("a no-marker launch must enter Global Home")
            };
            assert_eq!(state.explorer_root(), root.path());
            Ok(())
        })
        .unwrap();

        assert!(started.get());
    }

    #[test]
    fn parent_workspace_is_not_searched_for_home_dispatch() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let child = root.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let started = std::cell::Cell::new(false);

        run_application_at_with(&child, |location| {
            started.set(true);
            let AppLocation::GlobalHome(state) = location else {
                panic!("a child without an exact marker must enter Global Home")
            };
            assert_eq!(state.explorer_root(), child);
            Ok(())
        })
        .unwrap();

        assert!(started.get());
    }

    #[test]
    fn malformed_exact_workspace_marker_starts_workspace_home() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join(".atc-workspace.toml"), "invalid").unwrap();
        let started = std::cell::Cell::new(false);

        run_application_at_with(root.path(), |location| {
            started.set(true);
            assert!(matches!(location, AppLocation::Workspace(_)));
            Ok(())
        })
        .unwrap();

        assert!(started.get());
    }

    #[test]
    fn malformed_marker_is_repaired_from_home_and_contest_starts_without_restart() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let marker = crate::workspace::workspace_config_path(root.path());
        std::fs::write(&marker, "version = [\n").unwrap();
        let contest_id = "abc466";
        let destination = root.path().join(contest_id);
        save_healthy_contest(&destination, contest_id);
        let config_path = root.path().join("global-config.toml");
        std::fs::write(
            &config_path,
            "[defaults]\nlanguage = \"python\"\n[runner]\npython = \"python-home-repair\"\n",
        )
        .unwrap();

        let app_context = AppContext::from_launch_root(root.path())
            .expect("structural discovery must accept a safe malformed marker");
        assert!(matches!(app_context, AppContext::Workspace { .. }));

        let retained = Arc::new(Mutex::new(None));
        let task_retained = Arc::clone(&retained);
        let task_root = root.path().to_path_buf();
        let task_config = config_path.clone();
        let task: crate::tui::ContestSwitchTask = Arc::new(move |request, reporter| {
            let prepared = prepare_workspace_contest_entry_with(
                &task_root,
                &request,
                reporter,
                || Config::load_from(&task_config),
                configured_snapshot,
                |_, _, _, _, _| panic!("the repaired test contest already exists"),
                |_, _, _, _| panic!("the repaired test contest is healthy"),
            )?;
            *task_retained
                .lock()
                .map_err(|_| io::Error::other("repair test handoff is poisoned"))? = Some(prepared);
            Ok(())
        });
        let mut resolve = |candidate: &str| resolve_contest_open(&app_context, candidate);
        let cookie_location = crate::paths::CookieLocation {
            platform_base: root.path().join("platform"),
            state_dir: root.path().join("state"),
            file: root.path().join("state/cookie"),
        };
        let paths = crate::tui::HomeActionPaths::for_test(config_path, cookie_location);
        let mut terminal = RepairingWorkspaceHomeTerminal::new(
            marker.clone(),
            contest_id,
            "version = 1\npaths = []\n",
        );
        let mut submissions = crate::tui::SubmissionHub::new();

        let exit = crate::tui::run_home_with_terminal_and_paths(
            &mut terminal,
            root.path(),
            &mut submissions,
            &mut resolve,
            task,
            || {
                let prepared = take_prepared_open(&retained)?;
                start_prepared_contest_entry(prepared, &app_context, &runs)
                    .map_err(|error| error.to_string())
            },
            || {},
            &paths,
            || None,
        )
        .unwrap();

        let crate::tui::HomeExit::Contest(session) = exit else {
            panic!("the repaired marker must start the contest in the same Home session")
        };
        assert!(terminal.rendered_invalid_workspace);
        assert_eq!(terminal.repair_launches, 1);
        assert_eq!(session.input.destination, destination);
        assert_eq!(
            session.environment.config.defaults.language,
            Language::Python
        );
        assert_eq!(
            session.environment.config.runner.python,
            "python-home-repair"
        );
        runs.retire_contest(session).unwrap();
        submissions.shutdown().unwrap();
    }

    #[test]
    fn contest_entry_loads_one_config_and_auth_generation_before_creation_and_retains_them() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let config_path = root.path().join("global-config.toml");
        std::fs::write(
            &config_path,
            "[defaults]\nlanguage = \"python\"\n[runner]\npython = \"python-a\"\n",
        )
        .unwrap();
        let destination = root.path().join("abc500");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc500".to_string(),
            destination: destination.clone(),
        };
        let loads = std::cell::Cell::new(0);
        let auth_loads = std::cell::Cell::new(0);
        let disk_auth = std::cell::RefCell::new("REVEL_SESSION=entry-auth-a".to_string());
        let mut reporter = crate::ui::NullReporter;

        let prepared = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || {
                loads.set(loads.get() + 1);
                Config::load_from(&config_path)
            },
            || {
                auth_loads.set(auth_loads.get() + 1);
                AuthSnapshot::configured_for_test(&disk_auth.borrow())
            },
            |destination, contest_id, config, auth, _| {
                assert_eq!(config.defaults.language, Language::Python);
                assert_eq!(config.runner.python, "python-a");
                assert!(auth.credential_matches_for_test("REVEL_SESSION=entry-auth-a"));
                std::fs::write(
                    &config_path,
                    "[defaults]\nlanguage = \"cpp\"\n[runner]\npython = \"python-b\"\n",
                )?;
                *disk_auth.borrow_mut() = "REVEL_SESSION=entry-auth-b".to_string();
                save_healthy_contest(destination, contest_id);
                Ok(())
            },
            |_, _, _, _| panic!("a missing contest must not enter repair"),
        )
        .unwrap();

        assert_eq!(loads.get(), 1);
        assert_eq!(auth_loads.get(), 1);
        assert_eq!(prepared.input.destination, destination);
        assert_eq!(
            prepared.environment.config.defaults.language,
            Language::Python
        );
        assert_eq!(prepared.environment.config.runner.python, "python-a");
        assert!(
            prepared
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=entry-auth-a")
        );
        let disk = Config::load_from(&config_path).unwrap();
        assert_eq!(disk.defaults.language, Language::Cpp);
        assert_eq!(disk.runner.python, "python-b");

        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let session = start_prepared_contest_entry(prepared, &app_context, &runs).unwrap();
        assert_eq!(
            session.environment.config.defaults.language,
            Language::Python
        );
        assert_eq!(session.environment.config.runner.python, "python-a");
        assert!(
            session
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=entry-auth-a")
        );
        runs.retire_contest(session).unwrap();

        let next_destination = root.path().join("abc503");
        save_healthy_contest(&next_destination, "abc503");
        let next_request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Open,
            contest_id: "abc503".to_string(),
            destination: next_destination,
        };
        let next = prepare_workspace_contest_entry_with(
            root.path(),
            &next_request,
            &mut reporter,
            || {
                loads.set(loads.get() + 1);
                Config::load_from(&config_path)
            },
            || {
                auth_loads.set(auth_loads.get() + 1);
                AuthSnapshot::configured_for_test(&disk_auth.borrow())
            },
            |_, _, _, _, _| panic!("a healthy contest must not be created"),
            |_, _, _, _| panic!("a healthy contest must not be repaired"),
        )
        .unwrap();

        assert_eq!(loads.get(), 2, "each new entry loads one fresh generation");
        assert_eq!(auth_loads.get(), 2, "each new entry loads one fresh auth");
        assert_eq!(next.environment.config.defaults.language, Language::Cpp);
        assert_eq!(next.environment.config.runner.python, "python-b");
        assert!(
            next.environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=entry-auth-b")
        );
    }

    #[test]
    fn reopening_from_home_after_settings_save_loads_a_fresh_config_snapshot() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let destination = root.path().join("abc504");
        save_healthy_contest(&destination, "abc504");
        let config_path = root.path().join("config.toml");
        std::fs::write(
            &config_path,
            "[defaults]\nlanguage = \"python\"\n[runner]\npython = \"python-a\"\n",
        )
        .unwrap();
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Open,
            contest_id: "abc504".to_string(),
            destination: destination.clone(),
        };
        let mut reporter = crate::ui::NullReporter;
        let prepared = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Config::load_from(&config_path),
            configured_snapshot,
            |_, _, _, _, _| panic!("the test contest already exists"),
            |_, _, _, _| panic!("the test contest is healthy"),
        )
        .unwrap();
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let first = start_prepared_contest_entry(prepared, &app_context, &runs).unwrap();
        assert_eq!(first.environment.config.defaults.language, Language::Python);

        let mut settings = crate::settings_store::SettingsStore::load(&config_path).unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::DefaultLanguage,
                crate::settings::SettingValue::Language(Language::Cpp),
            )
            .unwrap();
        assert_eq!(
            settings.save().unwrap(),
            crate::settings_store::SaveOutcome::Saved
        );
        assert_eq!(
            first.environment.config.defaults.language,
            Language::Python,
            "an open contest keeps its original Settings snapshot"
        );
        runs.retire_contest(first).unwrap();

        let reopened = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Config::load_from(&config_path),
            configured_snapshot,
            |_, _, _, _, _| panic!("the test contest already exists"),
            |_, _, _, _| panic!("the test contest is healthy"),
        )
        .unwrap();
        let reopened = start_prepared_contest_entry(reopened, &app_context, &runs).unwrap();
        assert_eq!(reopened.environment.config.defaults.language, Language::Cpp);
        runs.retire_contest(reopened).unwrap();
    }

    /// P4D: a manual Open (the UI confirmation and the preparation thread) binds the Stress
    /// loads of each step to one contest snapshot. With existing Stress locks, each additional
    /// problem requires a manifest read before and after its locked read. Without a Stress
    /// directory the cost is independent of the number of problems. Each step parses once.
    #[test]
    fn manual_open_manifest_reads_grow_by_two_per_problem_only_with_saved_stress() {
        fn manual_open(problems: usize, stress: bool) -> (usize, usize) {
            let root = tempfile::tempdir().unwrap();
            write_empty_workspace(root.path());
            let id = "abc520";
            let indices = (0..problems).map(|n| format!("P{n}")).collect::<Vec<_>>();
            let contest = Contest {
                contest_id: id.into(),
                problems: indices.iter().map(|index| problem_for(id, index)).collect(),
            };
            let destination = root.path().join(id);
            workspace::save_metadata(&destination, &contest).unwrap();
            if stress {
                let saved = destination.join(".atc/stress/P0");
                std::fs::create_dir_all(&saved).unwrap();
                for index in &indices {
                    std::fs::File::create_new(
                        destination.join(format!(".atc/stress/.{index}.lock")),
                    )
                    .unwrap();
                }
                std::fs::write(saved.join("failed.in"), "1\n").unwrap();
                std::fs::write(saved.join("actual.out"), "2\n").unwrap();
                std::fs::write(saved.join("expected.out"), "3\n").unwrap();
                std::fs::write(
                    saved.join("meta.toml"),
                    format!(
                        "version = 1\ncontest = \"{id}\"\nproblem = \"P0\"\nkind = \"wrong-answer\"\ncase = 1\nbase_seed = 10\nseed = 10\n"
                    ),
                )
                .unwrap();
            }
            let config = Config::parse("[watch]\ncross_contest = true\n").unwrap();
            let (reads, parses) = workspace::manifest_reads::counts();
            assert!(matches!(
                PreparedWatchInput::resolve_for_switch(root.path(), id),
                Ok(SwitchTargetPreparation::Existing(_))
            ));
            let request = crate::tui::ContestSwitchRequest {
                mutation: crate::tui::ContestSwitchMutation::Open,
                contest_id: id.to_string(),
                destination: destination.clone(),
            };
            let entry = prepare_workspace_contest_entry_with(
                root.path(),
                &request,
                &mut crate::ui::NullReporter,
                || Ok(config.clone()),
                configured_snapshot,
                |_, _, _, _, _| panic!("the test contest already exists"),
                |_, _, _, _| panic!("the test contest is healthy"),
            )
            .unwrap();
            let (after_reads, after_parses) = workspace::manifest_reads::counts();
            assert_eq!(entry.input.stress_load_errors, vec![None; problems]);
            assert_eq!(entry.input.stress_cases[0].is_some(), stress);
            assert!(entry.input.stress_cases[1..].iter().all(Option::is_none));
            (after_reads - reads, after_parses - parses)
        }

        let (small, large) = (manual_open(10, false), manual_open(150, false));
        eprintln!(
            "manual Open without saved Stress: 10 problems {small:?}, 150 problems {large:?}"
        );
        assert_eq!(
            large.0, small.0,
            "no per-problem manifest read without .atc/stress"
        );
        assert_eq!(large.1, small.1, "no per-problem manifest parse");
        let (small, large) = (manual_open(10, true), manual_open(150, true));
        eprintln!("manual Open with saved Stress: 10 problems {small:?}, 150 problems {large:?}");
        // Two preparation steps, each with a pre- and post-read revalidation per problem.
        assert_eq!(large.0 - small.0, 2 * 2 * 140);
        assert_eq!(large.1, small.1, "no per-problem manifest parse");
    }

    /// P4C: preparing a Workspace contest view reads each problem's samples once per
    /// preparation step. The watcher validates again when the attached generation has
    /// no live pass, including a new session after Workspace Home.
    #[test]
    fn a_watched_contest_view_reads_its_samples_once_per_preparation_and_checks_new_scopes() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        for id in ["abc510", "abc511"] {
            let contest = Contest {
                contest_id: id.into(),
                problems: vec![
                    Problem {
                        sample_count: 2,
                        ..problem_for(id, "A")
                    },
                    Problem {
                        sample_count: 1,
                        ..problem_for(id, "B")
                    },
                ],
            };
            let destination = root.path().join(id);
            workspace::save_metadata(&destination, &contest).unwrap();
            for problem in &contest.problems {
                let sample = Sample {
                    input: "1\n".into(),
                    output: "1\n".into(),
                };
                workspace::save_samples(&destination, problem, &vec![sample; problem.sample_count])
                    .unwrap();
            }
        }
        let context = AppContext::from_launch_root(root.path()).unwrap();
        let mut runs = WorkspaceRuns::default();
        let config = Config::parse("[watch]\ncross_contest = true\n").unwrap();
        let reads = || workspace::sample_reads::under(root.path());
        let prepare = |id: &str| {
            let request = crate::tui::ContestSwitchRequest {
                mutation: crate::tui::ContestSwitchMutation::Open,
                contest_id: id.to_string(),
                destination: root.path().join(id),
            };
            prepare_workspace_contest_entry_with(
                root.path(),
                &request,
                &mut crate::ui::NullReporter,
                || Ok(config.clone()),
                configured_snapshot,
                |_, _, _, _, _| panic!("the test contest already exists"),
                |_, _, _, _| panic!("the test contest is healthy"),
            )
            .unwrap()
        };

        assert!(matches!(
            PreparedWatchInput::resolve_for_switch(root.path(), "abc510"),
            Ok(SwitchTargetPreparation::Existing(_))
        ));
        assert_eq!(reads(), 2, "the confirmation reads each problem once");
        let entry = prepare("abc510");
        assert_eq!(entry.input.sample_counts, [2, 1]);
        assert_eq!(reads(), 4, "the entry reads each problem once");
        let session = start_home_entry(entry, &context, &mut runs).unwrap();
        assert!(session.workspace_watched);
        assert_eq!(reads(), 6, "the watcher checks the first attached scope");

        runs.retire_contest(session).unwrap();
        let switched = start_prepared_contest_entry(prepare("abc511"), &context, &runs).unwrap();
        assert_eq!(
            reads(),
            10,
            "a display switch checks the new target once more"
        );

        runs.return_home(switched).unwrap();
        let reopened = start_home_entry(prepare("abc510"), &context, &mut runs).unwrap();
        assert!(reopened.workspace_watched);
        assert_eq!(reads(), 14, "a reopen from Home checks the new scope");
        runs.retire_contest(reopened).unwrap();
        runs.shutdown().unwrap();
    }

    #[test]
    fn contest_creation_rotation_is_retained_by_the_started_session() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let destination = root.path().join("abc509");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc509".to_string(),
            destination: destination.clone(),
        };
        let mut reporter = crate::ui::NullReporter;

        let prepared = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Ok(Config::default()),
            || AuthSnapshot::configured_for_test("REVEL_SESSION=creation-a"),
            |destination, contest_id, _, auth, _| {
                assert!(auth.credential_matches_for_test("REVEL_SESSION=creation-a"));
                let headers = [reqwest::header::HeaderValue::from_static(
                    "REVEL_SESSION=creation-b; Path=/",
                )];
                auth.observe_set_cookie_batch(
                    headers.iter(),
                    &reqwest::Url::parse("https://atcoder.jp/contests/abc509/tasks").unwrap(),
                );
                save_healthy_contest(destination, contest_id);
                Ok(())
            },
            |_, _, _, _| panic!("a missing contest must not enter repair"),
        )
        .unwrap();

        assert!(
            prepared
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=creation-b")
        );
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let session = start_prepared_contest_entry(prepared, &app_context, &runs).unwrap();
        assert!(
            session
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=creation-b")
        );
        runs.retire_contest(session).unwrap();
    }

    #[test]
    fn production_refresh_rebuild_preserves_the_active_contest_environment_snapshot() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("abc466");
        save_healthy_contest(&destination, "abc466");
        let config_path = root.path().join("config.toml");
        let config_a_text = "[defaults]\nlanguage = \"python\"\n[runner]\npython = \"python-a\"\n[editor]\ncommand = \"editor-a\"\n";
        let config_a = Config::parse(config_a_text).unwrap();
        std::fs::write(&config_path, config_a_text).unwrap();
        let input = PreparedWatchInput::load(&destination, Some("abc466")).unwrap();
        let auth_platform = root.path().join("auth-platform");
        let auth_state = auth_platform.join("atc").join("state");
        let auth_file = auth_state.join("cookie");
        std::fs::create_dir_all(&auth_state).unwrap();
        std::fs::write(&auth_file, "REVEL_SESSION=refresh-auth-b").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&auth_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let auth_b = SessionAuth::load_from_location_for_test(&crate::paths::CookieLocation {
            platform_base: auth_platform,
            state_dir: auth_state,
            file: auth_file.clone(),
        });
        let session = ContestSession::start_entry_for_test(
            PreparedContestEntry {
                input,
                environment: ContestEnvironment::from_snapshots(config_a, Arc::clone(&auth_b)),
            },
            &runs,
        )
        .unwrap();
        let mut settings = crate::settings_store::SettingsStore::load(&config_path).unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::DefaultLanguage,
                crate::settings::SettingValue::Language(Language::Cpp),
            )
            .unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::RunnerPython,
                crate::settings::SettingValue::String("python-b".to_string()),
            )
            .unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::EditorCommand,
                crate::settings::SettingValue::String("editor-b".to_string()),
            )
            .unwrap();
        assert_eq!(
            settings.save().unwrap(),
            crate::settings_store::SaveOutcome::Saved
        );
        assert_eq!(
            session.environment.config.defaults.language,
            Language::Python,
            "saving Settings must not mutate the active contest snapshot"
        );
        assert_eq!(session.environment.config.runner.python, "python-a");
        std::fs::write(&auth_file, "REVEL_SESSION=external-auth-x").unwrap();
        let refresh_auth = Arc::clone(&session.environment.auth);
        assert!(refresh_auth.credential_matches_for_test("REVEL_SESSION=refresh-auth-b"));
        let headers = [reqwest::header::HeaderValue::from_static(
            "REVEL_SESSION=refresh-auth-c; Path=/",
        )];
        refresh_auth.observe_set_cookie_batch(
            headers.iter(),
            &reqwest::Url::parse("https://atcoder.jp/contests/abc466/tasks").unwrap(),
        );
        assert_eq!(
            refresh_auth.persist_pending(),
            [crate::auth::AuthPersistenceWarning::Conflict]
        );
        assert!(
            std::fs::read_to_string(&auth_file)
                .is_ok_and(|value| value == "REVEL_SESSION=external-auth-x")
        );
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let atcoder = crate::atcoder::AtCoderClient::fixture(fixtures);
        let mut reporter = crate::ui::NullReporter;
        let prepared = super::super::refresh::prepare_refresh(
            &destination,
            "abc466",
            false,
            &atcoder,
            &mut reporter,
        )
        .unwrap();

        let rebuilt = rebuild_active_contest_session_after_refresh(
            session,
            prepared,
            crate::tui::RefreshResumeState::default(),
            &AppContext::Standalone {
                launch_root: root.path().to_path_buf(),
            },
            &runs,
        )
        .unwrap();

        assert_eq!(
            rebuilt.session.environment.config.defaults.language,
            Language::Python
        );
        assert!(Arc::ptr_eq(&rebuilt.session.environment.auth, &auth_b));
        assert!(
            rebuilt
                .session
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=refresh-auth-c")
        );
        assert_eq!(rebuilt.session.environment.config.runner.python, "python-a");
        assert_eq!(
            rebuilt
                .session
                .environment
                .config
                .editor
                .as_ref()
                .map(|editor| editor.command.as_str()),
            Some("editor-a")
        );
        let disk = Config::load_from(&config_path).unwrap();
        assert_eq!(disk.defaults.language, Language::Cpp);
        assert_eq!(disk.runner.python, "python-b");
        assert_eq!(
            disk.editor.as_ref().map(|editor| editor.command.as_str()),
            Some("editor-b")
        );
        runs.retire_contest(rebuilt.session).unwrap();
    }

    #[test]
    fn contest_template_activation_resolves_the_session_editor_snapshot_after_disk_changes() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("abc466");
        save_healthy_contest(&destination, "abc466");
        let templates_dir = root.path().join("templates");
        std::fs::create_dir(&templates_dir).unwrap();
        let python_template =
            crate::template::source_template_path(&templates_dir, Language::Python);
        std::fs::write(&python_template, "# live template\n").unwrap();
        let config_path = root.path().join("config.toml");
        let config_a =
            Config::parse("[defaults]\nlanguage = \"python\"\n[editor]\ncommand = \"editor-a\"\n")
                .unwrap();
        let input = PreparedWatchInput::load(&destination, Some("abc466")).unwrap();
        let session = ContestSession::start_entry_for_test(
            PreparedContestEntry {
                input,
                environment: ContestEnvironment::new(config_a),
            },
            &runs,
        )
        .unwrap();

        std::fs::write(
            &config_path,
            "[defaults]\nlanguage = \"cpp\"\n[editor]\ncommand = \"editor-b\"\n",
        )
        .unwrap();
        let activation = crate::tui::activate_contest_template_with_production_resolver_for_test(
            &session.input.destination,
            &session.input.contest,
            &session.environment.config,
            &templates_dir,
        )
        .unwrap();

        assert_eq!(activation.selected_language, Language::Python);
        assert_eq!(activation.default_language, Language::Python);
        assert_eq!(activation.target, python_template);
        assert_eq!(
            activation.resolved_editor.program.to_string_lossy(),
            "editor-a"
        );
        assert_ne!(
            activation.resolved_editor.program.to_string_lossy(),
            "editor-b"
        );
        assert_eq!(
            activation.resolved_editor.source,
            crate::editor::EditorSource::Config
        );
        let disk = Config::load_from(&config_path).unwrap();
        assert_eq!(disk.defaults.language, Language::Cpp);
        assert_eq!(
            disk.editor.as_ref().map(|editor| editor.command.as_str()),
            Some("editor-b")
        );
        runs.retire_contest(session).unwrap();
    }

    #[test]
    fn production_switch_starts_fresh_config_auth_and_workspace_routing_generations() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let old_destination = root.path().join("abc500");
        save_healthy_contest(&old_destination, "abc500");
        let old_input = PreparedWatchInput::load(&old_destination, Some("abc500")).unwrap();
        let config_a =
            Config::parse("[defaults]\nlanguage = \"python\"\n[runner]\npython = \"python-a\"\n")
                .unwrap();
        let config_path = root.path().join("config.toml");
        std::fs::write(
            &config_path,
            "[defaults]\nlanguage = \"python\"\n[runner]\npython = \"python-a\"\n",
        )
        .unwrap();
        let auth_a = SessionAuth::configured_for_test("REVEL_SESSION=switch-auth-a");
        let old_auth = Arc::clone(&auth_a);
        let old_session = ContestSession::start_entry_for_test(
            PreparedContestEntry {
                input: old_input,
                environment: ContestEnvironment::from_snapshots(config_a, auth_a),
            },
            &runs,
        )
        .unwrap();
        let old_rotation = [reqwest::header::HeaderValue::from_static(
            "REVEL_SESSION=switch-auth-c; Path=/",
        )];
        old_auth.observe_set_cookie_batch(
            old_rotation.iter(),
            &reqwest::Url::parse("https://atcoder.jp/contests/abc500/tasks").unwrap(),
        );
        assert!(old_auth.credential_matches_for_test("REVEL_SESSION=switch-auth-c"));

        std::fs::write(
            crate::workspace::workspace_config_path(root.path()),
            "version = 1\n\n[[paths]]\npattern = \"^abc503$\"\npath = \"fresh-routing\"\n",
        )
        .unwrap();
        let mut settings = crate::settings_store::SettingsStore::load(&config_path).unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::DefaultLanguage,
                crate::settings::SettingValue::Language(Language::Cpp),
            )
            .unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::RunnerPython,
                crate::settings::SettingValue::String("python-b".to_string()),
            )
            .unwrap();
        settings
            .document_mut()
            .set(
                crate::settings::SettingKey::EditorCommand,
                crate::settings::SettingValue::String("editor-b".to_string()),
            )
            .unwrap();
        assert_eq!(
            settings.save().unwrap(),
            crate::settings_store::SaveOutcome::Saved
        );
        assert_eq!(
            old_session.environment.config.defaults.language,
            Language::Python,
            "saving Settings must not mutate the contest being switched away from"
        );
        assert_eq!(old_session.environment.config.runner.python, "python-a");
        let new_destination = root.path().join("fresh-routing/abc503");
        save_healthy_contest(&new_destination, "abc503");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Open,
            contest_id: "abc503".to_string(),
            destination: new_destination.clone(),
        };
        let mut reporter = crate::ui::NullReporter;
        let prepared = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Config::load_from(&config_path),
            || AuthSnapshot::configured_for_test("REVEL_SESSION=external-auth-x"),
            |_, _, _, _, _| panic!("the freshly routed contest already exists"),
            |_, _, _, _| panic!("the freshly routed contest is healthy"),
        )
        .unwrap();

        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let new_session =
            switch_to_prepared_contest(old_session, prepared, &app_context, &runs).unwrap();

        assert_eq!(new_session.input.destination, new_destination);
        assert_eq!(
            new_session.environment.config.defaults.language,
            Language::Cpp
        );
        assert_eq!(new_session.environment.config.runner.python, "python-b");
        assert!(!Arc::ptr_eq(&new_session.environment.auth, &old_auth));
        assert!(
            new_session
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=external-auth-x")
        );
        assert_eq!(
            new_session
                .environment
                .config
                .editor
                .as_ref()
                .map(|editor| editor.command.as_str()),
            Some("editor-b")
        );
        runs.retire_contest(new_session).unwrap();
    }

    #[test]
    fn direct_workspace_entry_revalidates_marker_after_input_preparation_before_workers_start() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let marker = crate::workspace::workspace_config_path(root.path());
        let destination =
            workspace::resolve_active_workspace_contest_path(root.path(), "abc504").unwrap();
        save_healthy_contest(&destination, "abc504");
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let start_stages = std::cell::Cell::new(0);

        let error = match start_direct_contest_session_with_hooks(
            &destination,
            Some("abc504"),
            &app_context,
            ContestEnvironment::from_snapshots(
                Config::parse("[defaults]\nlanguage = \"python\"\n").unwrap(),
                configured_auth(),
            ),
            &runs,
            || std::fs::remove_file(&marker).unwrap(),
            |_| {
                start_stages.set(start_stages.get() + 1);
                Ok(())
            },
        ) {
            Ok(session) => {
                runs.retire_contest(session).unwrap();
                panic!("a deleted active marker must block the direct ContestSession start")
            }
            Err(error) => error,
        };

        assert!(error.to_string().contains("workspace config is missing"));
        assert_eq!(
            start_stages.get(),
            0,
            "no watcher or run worker may start before final workspace validation"
        );
        assert!(
            destination.is_dir(),
            "completed preparation is not rolled back"
        );
    }

    #[test]
    fn direct_workspace_entry_rejects_routing_change_after_input_preparation() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let marker = crate::workspace::workspace_config_path(root.path());
        std::fs::write(
            &marker,
            "version = 1\n\n[[paths]]\npattern = \"^abc505$\"\npath = \"routing-a\"\n",
        )
        .unwrap();
        let destination =
            workspace::resolve_active_workspace_contest_path(root.path(), "abc505").unwrap();
        save_healthy_contest(&destination, "abc505");
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let start_stages = std::cell::Cell::new(0);

        let error = match start_direct_contest_session_with_hooks(
            &destination,
            Some("abc505"),
            &app_context,
            ContestEnvironment::from_snapshots(
                Config::parse("[defaults]\nlanguage = \"python\"\n").unwrap(),
                configured_auth(),
            ),
            &runs,
            || {
                std::fs::write(
                    &marker,
                    "version = 1\n\n[[paths]]\npattern = \"^abc505$\"\npath = \"routing-b\"\n",
                )
                .unwrap();
            },
            |_| {
                start_stages.set(start_stages.get() + 1);
                Ok(())
            },
        ) {
            Ok(session) => {
                runs.retire_contest(session).unwrap();
                panic!("a changed active routing generation must block direct session start")
            }
            Err(error) => error,
        };

        let message = error.to_string();
        assert!(message.contains("workspace config changed after preparing contest"));
        assert!(message.contains("routing-a"));
        assert!(message.contains("routing-b"));
        assert_eq!(
            start_stages.get(),
            0,
            "no watcher or run worker may start for a stale destination"
        );
    }

    #[test]
    fn direct_standalone_entry_keeps_missing_marker_compatibility() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("abc506");
        save_healthy_contest(&destination, "abc506");
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        assert!(matches!(app_context, AppContext::Standalone { .. }));
        let start_stages = std::cell::Cell::new(0);
        let auth = SessionAuth::configured_for_test("REVEL_SESSION=direct-entry-auth");

        let session = start_direct_contest_session_with_hooks(
            &destination,
            Some("abc506"),
            &app_context,
            ContestEnvironment::from_snapshots(Config::default(), Arc::clone(&auth)),
            &runs,
            || {},
            |_| {
                start_stages.set(start_stages.get() + 1);
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(start_stages.get(), 2);
        assert!(Arc::ptr_eq(&session.environment.auth, &auth));
        runs.retire_contest(session).unwrap();
    }

    #[test]
    fn missing_and_invalid_auth_do_not_block_direct_contest_session_start() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("abc507");
        save_healthy_contest(&destination, "abc507");
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let invalid = AuthSnapshot::Invalid(crate::auth::AuthLoadError::from_io(&io::Error::new(
            io::ErrorKind::InvalidData,
            "secret-free test reason",
        )));

        for auth in [
            SessionAuth::from_snapshot(&AuthSnapshot::Missing),
            SessionAuth::from_snapshot(&invalid),
        ] {
            let session = start_direct_contest_session_with_hooks(
                &destination,
                Some("abc507"),
                &app_context,
                ContestEnvironment::from_snapshots(Config::default(), Arc::clone(&auth)),
                &runs,
                || {},
                |_| Ok(()),
            )
            .unwrap();
            assert!(Arc::ptr_eq(&session.environment.auth, &auth));
            runs.retire_contest(session).unwrap();
        }
    }

    #[test]
    fn invalid_global_config_blocks_contest_entry_before_creation() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let destination = root.path().join("abc501");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc501".to_string(),
            destination: destination.clone(),
        };
        let create_calls = std::cell::Cell::new(0);
        let auth_loads = std::cell::Cell::new(0);
        let mut reporter = crate::ui::NullReporter;

        let error = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Err(io::Error::new(io::ErrorKind::InvalidData, "malformed TOML").into()),
            || {
                auth_loads.set(auth_loads.get() + 1);
                configured_snapshot()
            },
            |_, _, _, _, _| {
                create_calls.set(create_calls.get() + 1);
                Ok(())
            },
            |_, _, _, _| panic!("invalid Global Config must not enter repair"),
        )
        .unwrap_err();

        assert!(error.to_string().contains("Global Config invalid"));
        assert_eq!(create_calls.get(), 0);
        assert_eq!(auth_loads.get(), 0);
        assert!(!destination.exists());
    }

    #[test]
    fn malformed_or_missing_active_workspace_marker_blocks_before_config_load() {
        for marker in [Some("not valid toml"), None] {
            let root = tempfile::tempdir().unwrap();
            if let Some(marker) = marker {
                std::fs::write(root.path().join(".atc-workspace.toml"), marker).unwrap();
            }
            let request = crate::tui::ContestSwitchRequest {
                mutation: crate::tui::ContestSwitchMutation::Create,
                contest_id: "abc502".to_string(),
                destination: root.path().join("abc502"),
            };
            let loads = std::cell::Cell::new(0);
            let mut reporter = crate::ui::NullReporter;

            let error = prepare_workspace_contest_entry_with(
                root.path(),
                &request,
                &mut reporter,
                || {
                    loads.set(loads.get() + 1);
                    Ok(Config::default())
                },
                configured_snapshot,
                |_, _, _, _, _| panic!("invalid workspace routing must not create a contest"),
                |_, _, _, _| panic!("invalid workspace routing must not repair a contest"),
            )
            .unwrap_err();

            assert!(error.to_string().contains("Workspace Config invalid"));
            assert_eq!(loads.get(), 0);
        }
    }

    #[test]
    fn active_marker_deleted_after_fetch_blocks_creation_before_any_workspace_mutation() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let marker = crate::workspace::workspace_config_path(root.path());
        let destination = root.path().join("abc466");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc466".to_string(),
            destination: destination.clone(),
        };
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let hook_calls = std::cell::Cell::new(0);
        let mut reporter = crate::ui::NullReporter;

        let error = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Ok(Config::parse("[defaults]\nlanguage = \"python\"\n")?),
            configured_snapshot,
            |destination, contest_id, config, auth, reporter| {
                super::super::contest::create_contest_in_active_workspace_with_parent_hook(
                    root.path(),
                    destination,
                    contest_id,
                    config,
                    auth,
                    reporter,
                    |language| Ok(crate::template::builtin_template(language).to_string()),
                    |_| Ok(crate::atcoder::AtCoderClient::fixture(&fixtures)),
                    || {
                        hook_calls.set(hook_calls.get() + 1);
                        std::fs::remove_file(&marker).unwrap();
                    },
                )
            },
            |_, _, _, _| panic!("a missing contest must not enter repair"),
        )
        .expect_err("losing an active workspace marker must abort fetched creation");

        assert_eq!(hook_calls.get(), 1, "the fetch phase must complete first");
        assert!(error.to_string().contains("workspace config is missing"));
        assert!(!destination.exists());
        assert!(
            std::fs::read_dir(root.path()).unwrap().next().is_none(),
            "no contest, staging directory, sources, tests, or metadata may be installed"
        );
    }

    #[test]
    fn neutral_open_resolution_only_previews_the_target() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let destination = root.path().join("abc473");
        save_healthy_contest(&destination, "abc473");
        let context = AppContext::from_launch_root(root.path()).unwrap();
        let resolution = resolve_contest_open(&context, "abc473");
        assert_eq!(
            resolution.destination.as_deref(),
            Some(destination.as_path())
        );
        assert!(resolution.error.is_none());
    }

    fn repair_request(contest_id: &str, destination: PathBuf) -> crate::tui::ContestSwitchRequest {
        crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Repair,
            contest_id: contest_id.to_string(),
            destination,
        }
    }

    #[test]
    fn loads_sample_counts_in_metadata_problem_order() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: [("A", 2), ("B", 0), ("C", 1)]
                .into_iter()
                .map(|(index, sample_count)| Problem {
                    sample_count,
                    ..problem(index)
                })
                .collect(),
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();
        workspace::save_samples(
            temp.path(),
            &contest.problems[0],
            &[
                Sample {
                    input: "1\n".to_string(),
                    output: "2\n".to_string(),
                },
                Sample {
                    input: "3\n".to_string(),
                    output: "4\n".to_string(),
                },
            ],
        )
        .unwrap();
        workspace::save_samples(
            temp.path(),
            &contest.problems[2],
            &[Sample {
                input: "5\n".to_string(),
                output: "6\n".to_string(),
            }],
        )
        .unwrap();
        let stress_a = temp.path().join(".atc").join("stress").join("A");
        std::fs::create_dir_all(&stress_a).unwrap();
        std::fs::write(stress_a.join("failed.in"), "7\n").unwrap();
        std::fs::write(stress_a.join("actual.out"), "9\n").unwrap();
        std::fs::write(stress_a.join("expected.out"), "8\n").unwrap();
        std::fs::write(
            stress_a.join("meta.toml"),
            "version = 1\ncontest = \"contest\"\nproblem = \"A\"\nkind = \"wrong-answer\"\ncase = 1\nbase_seed = 10\nseed = 10\n",
        )
        .unwrap();

        let (loaded_contest, sample_counts, stress_cases, stress_load_errors, user_inputs) =
            load_watch_input(temp.path(), None).unwrap();

        assert_eq!(loaded_contest.contest_id, "contest");
        assert_eq!(
            loaded_contest
                .problems
                .iter()
                .map(|problem| problem.index.as_str())
                .collect::<Vec<_>>(),
            ["A", "B", "C"]
        );
        assert_eq!(sample_counts, [2, 0, 1]);
        assert_eq!(
            stress_cases,
            [
                Some(Sample {
                    input: "7\n".to_string(),
                    output: "8\n".to_string(),
                }),
                None,
                None,
            ]
        );
        assert_eq!(stress_load_errors, [None, None, None]);
        assert!(user_inputs.iter().all(|state| {
            state
                .ready()
                .is_some_and(|ready| ready.persisted().is_empty())
        }));
    }

    #[test]
    fn loading_tui_contest_rejects_missing_official_samples() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![Problem {
                sample_count: 1,
                ..problem("A")
            }],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();
        let error = load_watch_input(temp.path(), None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("local samples"));
        assert_eq!(workspace::load_metadata(temp.path()).unwrap(), contest);
    }

    #[test]
    fn loading_tui_contest_rejects_duplicate_task_ids() {
        let temp = tempfile::tempdir().unwrap();
        workspace::save_metadata(
            temp.path(),
            &Contest {
                contest_id: "contest".to_string(),
                problems: vec![problem("A"), problem("B")],
            },
        )
        .unwrap();
        let path = temp.path().join(".atc/contest.toml");
        let metadata = std::fs::read_to_string(&path)
            .unwrap()
            .replace("contest_b", "contest_a");
        std::fs::write(&path, &metadata).unwrap();

        let error = load_watch_input(temp.path(), None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("duplicate task ID"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), metadata);
    }

    #[test]
    fn loading_tui_contest_reports_unusable_saved_stress_case() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A")],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();
        let target = temp.path().join(".atc/stress/A");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("meta.toml"), "broken = [").unwrap();

        let prepared = PreparedWatchInput::load(temp.path(), None).unwrap();
        assert_eq!(prepared.stress_cases, [None]);
        assert!(
            prepared.stress_load_errors[0]
                .as_ref()
                .unwrap()
                .contains(".atc/stress/A")
        );
        assert_eq!(
            std::fs::read_to_string(target.join("meta.toml")).unwrap(),
            "broken = ["
        );
    }

    #[test]
    fn loading_tui_contest_keeps_another_problems_staging_error_local() {
        let runs = WorkspaceRuns::default();
        for partial_metadata in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let contest = Contest {
                contest_id: "contest".to_string(),
                problems: vec![problem("A"), problem("B")],
            };
            workspace::save_metadata(temp.path(), &contest).unwrap();
            let staging = temp
                .path()
                .join(".atc/stress/.stress-staging-1-B-interrupted");
            std::fs::create_dir_all(&staging).unwrap();
            if partial_metadata {
                std::fs::create_dir(staging.join("new")).unwrap();
                std::fs::write(staging.join("new/meta.toml"), "version =").unwrap();
            }

            let prepared = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap();
            let session = ContestSession::start(
                PreparedWatchInput::load(temp.path(), Some("contest")).unwrap(),
                &RunnerConfig::default(),
                &runs,
            )
            .unwrap();
            runs.retire_contest(session).unwrap();
            assert_eq!(prepared.sample_counts, [0, 0]);
            assert_eq!(prepared.stress_cases, [None, None]);
            assert_eq!(prepared.stress_load_errors[0], None);
            let error = prepared.stress_load_errors[1].as_ref().unwrap();
            assert!(error.contains("recovery check"), "{error}");
            assert!(error.contains(".stress-staging-1-B-interrupted"), "{error}");
            let mut app = crate::tui::app::WatchApp::new_with_session_data(
                &prepared.contest,
                prepared.sample_counts,
                prepared.stress_cases,
                prepared.user_inputs,
            )
            .unwrap();
            for (problem, error) in prepared.stress_load_errors.into_iter().enumerate() {
                if let Some(error) = error {
                    app.set_saved_stress_load_error(problem, error);
                }
            }
            assert_eq!(app.problems()[0].run.phase, crate::tui::app::RunPhase::Idle);
            assert_eq!(
                app.problems()[1].run.phase,
                crate::tui::app::RunPhase::Failed
            );
            assert!(app.select_problem(1));
            assert!(
                app.current_problem()
                    .unwrap()
                    .run
                    .error
                    .as_ref()
                    .unwrap()
                    .contains("recovery")
            );
            assert!(app.select_problem(0));
            std::fs::write(temp.path().join("A.cpp"), "not valid C++").unwrap();
            std::fs::write(temp.path().join("B.cpp"), "not valid C++").unwrap();
            let runner = RunnerConfig {
                cpp_compiler: "definitely-not-a-real-compiler".to_string(),
                ..RunnerConfig::default()
            };
            assert!(
                crate::commands::test::test_problem(
                    temp.path(),
                    "contest",
                    &contest.problems[0],
                    &temp
                        .path()
                        .join(format!("{}.cpp", contest.problems[0].index)),
                    Language::Cpp,
                    &runner,
                    false,
                    &mut crate::ui::NullReporter,
                )
                .is_ok()
            );
            let blocked = crate::commands::test::test_problem(
                temp.path(),
                "contest",
                &contest.problems[1],
                &temp
                    .path()
                    .join(format!("{}.cpp", contest.problems[1].index)),
                Language::Cpp,
                &runner,
                false,
                &mut crate::ui::NullReporter,
            )
            .unwrap_err();
            assert!(blocked.to_string().contains("recovery"));
            assert!(staging.is_dir());
            if partial_metadata {
                std::fs::remove_file(staging.join("new/meta.toml")).unwrap();
                std::fs::remove_dir(staging.join("new")).unwrap();
            }
            std::fs::remove_dir(&staging).unwrap();
            let reloaded = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap();
            assert_eq!(reloaded.stress_load_errors, [None, None]);
            assert!(app.source_changed(1, temp.path().join("B.cpp"), Language::Cpp));
            let rerun = app.queue_run(1).unwrap();
            assert!(app.run_started(1, rerun.run_id));
            assert!(
                crate::commands::test::test_problem(
                    temp.path(),
                    "contest",
                    &contest.problems[1],
                    &temp
                        .path()
                        .join(format!("{}.cpp", contest.problems[1].index)),
                    Language::Cpp,
                    &runner,
                    false,
                    &mut crate::ui::NullReporter,
                )
                .is_ok()
            );
            assert!(app.run_event(1, rerun.run_id, TestEvent::NoSamples));
            assert_eq!(
                app.problems()[1].run.phase,
                crate::tui::app::RunPhase::NoSamples
            );
            assert!(app.problems()[1].run.error.is_none());
        }
    }

    #[test]
    fn unknown_legacy_staging_owner_still_blocks_tui_startup() {
        let temp = tempfile::tempdir().unwrap();
        workspace::save_metadata(
            temp.path(),
            &Contest {
                contest_id: "contest".to_string(),
                problems: vec![problem("A"), problem("B")],
            },
        )
        .unwrap();
        let staging = temp
            .path()
            .join(".atc/stress/.stress-staging-legacy-unknown");
        std::fs::create_dir_all(&staging).unwrap();
        let error = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap_err();
        assert!(error.to_string().contains("recovery"));
        assert!(staging.is_dir());
    }

    #[test]
    fn problem_local_staging_cannot_hide_unknown_owner_at_tui_startup() {
        let temp = tempfile::tempdir().unwrap();
        workspace::save_metadata(
            temp.path(),
            &Contest {
                contest_id: "contest".to_string(),
                problems: vec![problem("A"), problem("B")],
            },
        )
        .unwrap();
        let root = temp.path().join(".atc/stress");
        let a = root.join(".stress-staging-1-A-local");
        let b = root.join(".stress-staging-1-B-local");
        let unknown = root.join(".stress-staging-zunknown");
        for path in [&a, &b, &unknown] {
            std::fs::create_dir_all(path).unwrap();
        }

        let error = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap_err();
        assert!(
            matches!(&error, AppError::Io(error) if crate::stress::is_unscoped_load_error(error))
        );
        assert!(error.to_string().contains(".stress-staging-zunknown"));
        assert!(a.is_dir() && b.is_dir() && unknown.is_dir());
    }

    #[test]
    fn tui_sample_run_displays_saved_stress_read_error() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A")],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();
        let source = temp.path().join("A.cpp");
        std::fs::write(&source, "not valid C++").unwrap();
        let prepared = PreparedWatchInput::load(temp.path(), None).unwrap();
        let mut app = crate::tui::app::WatchApp::new_with_session_data(
            &prepared.contest,
            prepared.sample_counts,
            prepared.stress_cases,
            prepared.user_inputs,
        )
        .unwrap();
        let target = temp.path().join(".atc/stress/A");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("meta.toml"), "broken = [").unwrap();

        app.source_changed(0, source, Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        let error = crate::commands::test::test_problem(
            temp.path(),
            "contest",
            &contest.problems[0],
            &temp
                .path()
                .join(format!("{}.cpp", contest.problems[0].index)),
            Language::Cpp,
            &RunnerConfig {
                cpp_compiler: "definitely-not-a-real-compiler".to_string(),
                ..RunnerConfig::default()
            },
            false,
            &mut crate::ui::NullReporter,
        )
        .unwrap_err();
        assert!(app.run_failed(0, request.run_id, error.to_string()));
        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.phase, crate::tui::app::RunPhase::Failed);
        assert!(run.error.as_ref().unwrap().contains("saved stress case"));
    }

    #[test]
    fn missing_user_input_directories_prepare_problem_local_ready_empty_states() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A"), problem("B")],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();

        let prepared = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap();

        assert_eq!(prepared.user_inputs.len(), 2);
        for state in &prepared.user_inputs {
            let ready = state.ready().expect("missing storage is Ready, not Error");
            assert!(ready.persisted().is_empty());
            assert!(ready.edit().is_none());
        }
    }

    #[test]
    fn persisted_user_inputs_load_in_id_order_with_exact_problem_local_content() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A"), problem("B")],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();
        assert_eq!(
            crate::user_input::create_user_input(temp.path(), "A", "one\r\n\r\n").unwrap(),
            1
        );
        assert_eq!(
            crate::user_input::create_user_input(temp.path(), "A", "deleted").unwrap(),
            2
        );
        assert_eq!(
            crate::user_input::create_user_input(temp.path(), "A", "three\n\n").unwrap(),
            3
        );
        crate::user_input::delete_user_input(temp.path(), "A", 2).unwrap();
        assert_eq!(
            crate::user_input::create_user_input(temp.path(), "B", "B only\n").unwrap(),
            1
        );

        let prepared = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap();
        let a = prepared.user_inputs[0].ready().unwrap().persisted();
        let b = prepared.user_inputs[1].ready().unwrap().persisted();

        assert_eq!(a.iter().map(|input| input.id).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(a[0].content, "one\r\n\r\n");
        assert_eq!(a[1].content, "three\n\n");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].id, 1);
        assert_eq!(b[0].content, "B only\n");
    }

    #[test]
    fn one_problem_user_input_load_error_does_not_abort_the_contest_session_state() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A"), problem("B")],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();
        let invalid_problem = temp.path().join(".atc/user-inputs/A");
        std::fs::create_dir_all(&invalid_problem).unwrap();
        std::fs::write(invalid_problem.join("1.in"), [0xff, 0xfe]).unwrap();
        crate::user_input::create_user_input(temp.path(), "B", "healthy\r\n").unwrap();

        let prepared = PreparedWatchInput::load(temp.path(), Some("contest")).unwrap();

        let error = prepared.user_inputs[0]
            .error_message()
            .expect("invalid UTF-8 must remain an explicit problem-local error");
        assert!(error.contains("problem A"));
        assert!(error.contains("UTF-8"));
        assert!(prepared.user_inputs[0].ready().is_none());
        assert_eq!(
            prepared.user_inputs[1].ready().unwrap().persisted(),
            [PersistedUserInputState {
                id: 1,
                content: "healthy\r\n".to_string(),
            }]
        );

        let app = crate::tui::app::WatchApp::new_with_session_data(
            &prepared.contest,
            prepared.sample_counts.clone(),
            prepared.stress_cases.clone(),
            prepared.user_inputs.clone(),
        )
        .expect("a local User Input error must not prevent WatchApp construction");
        assert_eq!(app.problems().len(), 2);
        assert!(app.problems()[0].user_inputs.error_message().is_some());
        assert!(app.problems()[1].user_inputs.ready().is_some());
    }

    #[test]
    fn beginning_a_user_input_draft_does_not_mutate_storage() {
        let temp = tempfile::tempdir().unwrap();
        save_healthy_contest(temp.path(), "abc123");
        crate::user_input::create_user_input(temp.path(), "A", "persisted\r\n").unwrap();
        let problem_directory = temp.path().join(".atc/user-inputs/A");
        let snapshot = || {
            let mut files = std::fs::read_dir(&problem_directory)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        std::fs::read(entry.path()).unwrap(),
                    )
                })
                .collect::<Vec<_>>();
            files.sort_by(|left, right| left.0.cmp(&right.0));
            files
        };
        let before = snapshot();
        let prepared = PreparedWatchInput::load(temp.path(), Some("abc123")).unwrap();
        let mut app = crate::tui::app::WatchApp::new_with_session_data(
            &prepared.contest,
            prepared.sample_counts,
            prepared.stress_cases,
            prepared.user_inputs,
        )
        .unwrap();

        app.begin_new_user_input().unwrap();

        assert_eq!(snapshot(), before);
        let ready = app.current_problem().unwrap().user_inputs.ready().unwrap();
        assert_eq!(
            ready.edit().unwrap().target(),
            crate::tui::app::UserInputEditTarget::Draft
        );
        assert_eq!(ready.edit().unwrap().buffer(), "");
    }

    #[test]
    fn fresh_prepared_contest_state_reloads_inputs_without_old_draft_or_edit() {
        let temp = tempfile::tempdir().unwrap();
        let old_destination = temp.path().join("old");
        let new_destination = temp.path().join("new");
        save_healthy_contest(&old_destination, "abc123");
        save_healthy_contest(&new_destination, "abc467");
        crate::user_input::create_user_input(&old_destination, "A", "old\n").unwrap();
        crate::user_input::create_user_input(&new_destination, "A", "new\r\n").unwrap();
        let mut old = PreparedWatchInput::load(&old_destination, Some("abc123")).unwrap();
        old.user_inputs[0]
            .ready_mut()
            .unwrap()
            .begin_persisted_edit(1)
            .unwrap();
        old.user_inputs[0]
            .ready_mut()
            .unwrap()
            .edit_mut()
            .unwrap()
            .replace_buffer("unsaved old edit\n".to_string());

        let fresh = PreparedWatchInput::load(&new_destination, Some("abc467")).unwrap();

        let ready = fresh.user_inputs[0].ready().unwrap();
        assert!(ready.edit().is_none());
        assert_eq!(
            ready.persisted(),
            [PersistedUserInputState {
                id: 1,
                content: "new\r\n".to_string(),
            }]
        );
    }

    #[test]
    fn requested_contest_id_must_match_loaded_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "arc001".to_string(),
            problems: vec![problem_for("arc001", "A")],
        };
        workspace::save_metadata(temp.path(), &contest).unwrap();

        let error = load_watch_input(temp.path(), Some("abc466"))
            .expect_err("resolved destination metadata must match the requested contest");

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn healthy_mapped_existing_contest_is_prepared_for_switch() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = [{ pattern = \"^abc[0-9]+$\", path = \"AtCoder/ABC\" }]\n",
        )
        .unwrap();
        let destination = root.path().join("AtCoder/ABC/abc467");
        save_healthy_contest(&destination, "abc467");

        let SwitchTargetPreparation::Existing(prepared) =
            PreparedWatchInput::resolve_for_switch(root.path(), "abc467").unwrap()
        else {
            panic!("healthy contest must resolve as existing");
        };

        assert_eq!(prepared.destination, destination);
        assert_eq!(prepared.contest.contest_id, "abc467");
        assert_eq!(prepared.sample_counts, [0]);
    }

    #[test]
    fn missing_contests_preview_mapped_and_fallback_destinations_without_mutation() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = [{ pattern = \"^abc[0-9]+$\", path = \"AtCoder/ABC\" }]\n",
        )
        .unwrap();

        let mapped = PreparedWatchInput::resolve_for_switch(root.path(), "abc470").unwrap();
        let fallback = PreparedWatchInput::resolve_for_switch(root.path(), "typical90").unwrap();

        assert!(matches!(
            mapped,
            SwitchTargetPreparation::Missing { destination }
                if destination == root.path().join("AtCoder/ABC/abc470")
        ));
        assert!(matches!(
            fallback,
            SwitchTargetPreparation::Missing { destination }
                if destination == root.path().join("typical90")
        ));
        assert!(!root.path().join("AtCoder").exists());
        assert!(!root.path().join("typical90").exists());
    }

    #[test]
    fn create_switch_revalidates_mapping_before_calling_creation_core() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join(".atc-workspace.toml");
        std::fs::write(
            &config,
            "version = 1\npaths = [{ pattern = \"^abc\", path = \"one\" }]\n",
        )
        .unwrap();
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc470".to_string(),
            destination: root.path().join("one/abc470"),
        };
        std::fs::write(
            &config,
            "version = 1\npaths = [{ pattern = \"^abc\", path = \"two\" }]\n",
        )
        .unwrap();
        let mut reporter = crate::ui::NullReporter;

        let error = create_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |_, _, _| panic!("stale preview must not start creation"),
        )
        .unwrap_err();

        assert!(error.to_string().contains("workspace config changed"));
        assert!(!root.path().join("one").exists());
        assert!(!root.path().join("two").exists());
    }

    #[test]
    fn create_switch_loads_complete_session_input_before_success() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
        let destination = root.path().join("abc470");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc470".to_string(),
            destination: destination.clone(),
        };
        let mut reporter = crate::ui::NullReporter;

        let prepared = create_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |destination, contest_id, _| {
                let mut problem = problem_for(contest_id, "A");
                problem.sample_count = 1;
                workspace::save_metadata(
                    destination,
                    &Contest {
                        contest_id: contest_id.to_string(),
                        problems: vec![problem.clone()],
                    },
                )?;
                workspace::save_samples(
                    destination,
                    &problem,
                    &[Sample {
                        input: "1\n".to_string(),
                        output: "2\n".to_string(),
                    }],
                )?;
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(prepared.destination, destination);
        assert_eq!(prepared.contest.contest_id, "abc470");
        assert_eq!(prepared.sample_counts, [1]);
        assert_eq!(prepared.stress_cases, [None]);
    }

    #[test]
    fn create_switch_sample_fetch_failure_installs_nothing() {
        #[derive(Default)]
        struct FetchReporter {
            failed_problems: Vec<String>,
            workspace_created: bool,
        }

        impl Reporter for FetchReporter {
            fn report(&mut self, event: crate::ui::Event<'_>) {
                match event {
                    crate::ui::Event::ProblemFetchFailed { index, .. } => {
                        self.failed_problems.push(index.to_string());
                    }
                    crate::ui::Event::WorkspaceCreated { .. } => self.workspace_created = true,
                    _ => {}
                }
            }
        }

        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "mini".to_string(),
            destination: root.path().join("mini"),
        };
        let fixtures = root.path().join("fixtures");
        std::fs::create_dir_all(fixtures.join("contests")).unwrap();
        std::fs::create_dir_all(fixtures.join("problems")).unwrap();
        std::fs::write(
            fixtures.join("contests/mini.html"),
            r#"<table><tbody>
                <tr><td><a href="/contests/mini/tasks/mini_a">A</a></td><td><a href="/contests/mini/tasks/mini_a">A</a></td></tr>
                <tr><td><a href="/contests/mini/tasks/mini_b">B</a></td><td><a href="/contests/mini/tasks/mini_b">B</a></td></tr>
            </tbody></table>"#,
        )
        .unwrap();
        std::fs::write(
            fixtures.join("problems/mini_a.html"),
            r#"<div id="task-statement"><span class="lang-en">
                <div class="part"><section><h3>Sample Input 1</h3><pre>1
</pre></section></div>
                <div class="part"><section><h3>Sample Output 1</h3><pre>2
</pre></section></div>
            </span></div>"#,
        )
        .unwrap();
        let client = crate::atcoder::AtCoderClient::fixture(&fixtures);
        let mut reporter = FetchReporter::default();

        let error = create_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |destination, contest_id, reporter| {
                super::super::new::new_at_in_workspace(
                    root.path(),
                    destination,
                    contest_id,
                    Language::Cpp,
                    crate::template::builtin_template(Language::Cpp),
                    &client,
                    reporter,
                )
            },
        )
        .expect_err("strict create must fail when any problem page is unavailable");

        assert!(matches!(error, AppError::AtCoder(_)));
        assert!(!request.destination.exists());
        assert!(!reporter.workspace_created);
        assert_eq!(reporter.failed_problems, ["B"]);
    }

    #[test]
    fn create_or_post_create_failure_never_touches_the_active_contest() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
        let active = root.path().join("abc123");
        save_healthy_contest(&active, "abc123");
        let active_before = std::fs::read(active.join(".atc/contest.toml")).unwrap();
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc470".to_string(),
            destination: root.path().join("abc470"),
        };
        let mut reporter = crate::ui::NullReporter;

        let error = create_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |_, _, _| Err(io::Error::other("network unavailable").into()),
        )
        .unwrap_err();

        assert!(error.to_string().contains("network unavailable"));
        assert_eq!(
            std::fs::read(active.join(".atc/contest.toml")).unwrap(),
            active_before
        );
    }

    #[test]
    fn post_create_validation_failure_preserves_old_and_partial_destinations() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
        let active = root.path().join("abc123");
        save_healthy_contest(&active, "abc123");
        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Create,
            contest_id: "abc470".to_string(),
            destination: root.path().join("abc470"),
        };
        let mut reporter = crate::ui::NullReporter;

        let error = create_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |destination, _, _| {
                std::fs::create_dir_all(destination.join(".atc"))?;
                std::fs::write(destination.join(".atc/contest.toml"), "invalid")?;
                Ok(())
            },
        )
        .unwrap_err();

        assert!(error.to_string().contains("ownership"));
        assert_eq!(
            workspace::load_metadata(&active).unwrap().contest_id,
            "abc123"
        );
        assert!(request.destination.join(".atc/contest.toml").exists());
    }

    #[test]
    fn invalid_targets_are_rejected_and_missing_targets_are_previewed_without_mutation() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
        let active = root.path().join("abc123");
        save_healthy_contest(&active, "abc123");
        let before = std::fs::read(active.join(".atc/contest.toml")).unwrap();

        let invalid = switch_error(root.path(), "../abc467");
        assert!(invalid.destination.is_none());
        assert_eq!(invalid.error.kind(), io::ErrorKind::InvalidInput);

        let missing = PreparedWatchInput::resolve_for_switch(root.path(), "abc467").unwrap();
        assert!(matches!(
            missing,
            SwitchTargetPreparation::Missing { destination }
                if destination == root.path().join("abc467")
        ));
        assert!(!root.path().join("abc467").exists());
        assert_eq!(
            std::fs::read(active.join(".atc/contest.toml")).unwrap(),
            before
        );
    }

    #[test]
    fn unknown_metadata_owner_is_rejected_without_mutation_or_touching_active_contest() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = []\n",
        )
        .unwrap();
        let active = root.path().join("abc123");
        save_healthy_contest(&active, "abc123");
        let missing_metadata = root.path().join("abc466");
        std::fs::create_dir(&missing_metadata).unwrap();
        let invalid = root.path().join("abc467");
        std::fs::create_dir_all(invalid.join(".atc")).unwrap();
        std::fs::write(invalid.join(".atc/contest.toml"), "invalid metadata").unwrap();
        let invalid_before = std::fs::read(invalid.join(".atc/contest.toml")).unwrap();

        assert!(matches!(
            PreparedWatchInput::resolve_for_switch(root.path(), "abc466").unwrap(),
            SwitchTargetPreparation::RepairRequired { destination }
                if destination == missing_metadata
        ));

        let error = match PreparedWatchInput::resolve_for_switch(root.path(), "abc467") {
            Ok(_) => panic!("metadata with unknown owner cannot offer automatic repair"),
            Err(error) => error,
        };
        assert!(error.error.to_string().contains("ownership"));
        assert_eq!(
            std::fs::read(invalid.join(".atc/contest.toml")).unwrap(),
            invalid_before
        );
        assert_eq!(
            workspace::load_metadata(&active).unwrap().contest_id,
            "abc123"
        );
    }

    #[test]
    fn repair_switch_revalidates_mapping_before_calling_repair_core() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join(".atc-workspace.toml");
        std::fs::write(
            &config,
            "version = 1\npaths = [{ pattern = \"^abc\", path = \"one\" }]\n",
        )
        .unwrap();
        let destination = root.path().join("one/abc470");
        std::fs::create_dir_all(&destination).unwrap();
        let request = repair_request("abc470", destination.clone());
        std::fs::write(
            &config,
            "version = 1\npaths = [{ pattern = \"^abc\", path = \"two\" }]\n",
        )
        .unwrap();
        let mut reporter = crate::ui::NullReporter;

        let error = repair_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |_, _, _| panic!("stale preview must not start repair"),
        )
        .unwrap_err();

        assert!(error.to_string().contains("workspace config changed"));
        assert!(destination.is_dir());
        assert!(!root.path().join("two").exists());
    }

    #[test]
    fn repair_switch_loads_metadata_samples_and_saved_stress_before_success() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let destination = root.path().join("abc470");
        std::fs::create_dir(&destination).unwrap();
        let request = repair_request("abc470", destination.clone());
        let mut reporter = crate::ui::NullReporter;

        let prepared = repair_and_prepare_contest_switch_with(
            root.path(),
            &request,
            &mut reporter,
            |destination, contest_id, _| {
                let mut problem = problem_for(contest_id, "A");
                problem.sample_count = 1;
                workspace::save_metadata(
                    destination,
                    &Contest {
                        contest_id: contest_id.to_string(),
                        problems: vec![problem.clone()],
                    },
                )?;
                workspace::save_samples(
                    destination,
                    &problem,
                    &[Sample {
                        input: "1\n".to_string(),
                        output: "2\n".to_string(),
                    }],
                )?;
                let stress = destination.join(".atc/stress/A");
                std::fs::create_dir_all(&stress)?;
                std::fs::write(stress.join("failed.in"), "3\n")?;
                std::fs::write(stress.join("actual.out"), "5\n")?;
                std::fs::write(stress.join("expected.out"), "4\n")?;
                std::fs::write(
                    stress.join("meta.toml"),
                    "version = 1\ncontest = \"abc470\"\nproblem = \"A\"\nkind = \"wrong-answer\"\ncase = 1\nbase_seed = 9\nseed = 9\n",
                )?;
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(prepared.destination, destination);
        assert_eq!(prepared.contest.contest_id, "abc470");
        assert_eq!(prepared.sample_counts, [1]);
        assert_eq!(
            prepared.stress_cases,
            [Some(Sample {
                input: "3\n".to_string(),
                output: "4\n".to_string(),
            })]
        );
    }

    #[test]
    fn repair_completion_requires_healthy_metadata_and_keeps_stress_errors_local() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let mut reporter = crate::ui::NullReporter;

        let still_invalid = root.path().join("abc470");
        std::fs::create_dir(&still_invalid).unwrap();
        let error = repair_and_prepare_contest_switch_with(
            root.path(),
            &repair_request("abc470", still_invalid.clone()),
            &mut reporter,
            |_, _, _| Ok(()),
        )
        .unwrap_err();
        assert!(error.to_string().contains("still requires repair"));
        assert!(still_invalid.is_dir());

        let metadata_race = root.path().join("abc473");
        std::fs::create_dir(&metadata_race).unwrap();
        let metadata_path = metadata_race.join(".atc/contest.toml");
        let error = repair_and_prepare_contest_switch_with_final_hook(
            root.path(),
            &repair_request("abc473", metadata_race.clone()),
            &mut reporter,
            |destination, contest_id, _| {
                workspace::save_metadata(
                    destination,
                    &Contest {
                        contest_id: contest_id.to_string(),
                        problems: vec![problem_for(contest_id, "A")],
                    },
                )?;
                Ok(())
            },
            || std::fs::write(&metadata_path, "invalid after inspection").unwrap(),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            AppError::Io(source) if source.kind() == io::ErrorKind::InvalidData
        ));
        assert_eq!(
            std::fs::read_to_string(metadata_path).unwrap(),
            "invalid after inspection"
        );

        let invalid_samples = root.path().join("abc471");
        std::fs::create_dir(&invalid_samples).unwrap();
        let error = repair_and_prepare_contest_switch_with(
            root.path(),
            &repair_request("abc471", invalid_samples.clone()),
            &mut reporter,
            |destination, contest_id, _| {
                workspace::save_metadata(
                    destination,
                    &Contest {
                        contest_id: contest_id.to_string(),
                        problems: vec![problem_for(contest_id, "A")],
                    },
                )?;
                std::fs::create_dir_all(destination.join("tests/A"))?;
                std::fs::write(destination.join("tests/A/sample-1.in"), "1\n")?;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("still requires repair"));
        assert!(invalid_samples.join("tests/A/sample-1.in").exists());

        let invalid_stress = root.path().join("abc472");
        std::fs::create_dir(&invalid_stress).unwrap();
        let prepared = repair_and_prepare_contest_switch_with(
            root.path(),
            &repair_request("abc472", invalid_stress.clone()),
            &mut reporter,
            |destination, contest_id, _| {
                workspace::save_metadata(
                    destination,
                    &Contest {
                        contest_id: contest_id.to_string(),
                        problems: vec![problem_for(contest_id, "A")],
                    },
                )?;
                std::fs::write(destination.join(".atc/stress"), "not a directory")?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(prepared.stress_cases, [None]);
        assert!(
            prepared.stress_load_errors[0]
                .as_ref()
                .is_some_and(|error| error.contains("recovery check"))
        );
        assert!(invalid_stress.join(".atc/stress").is_file());
    }

    #[test]
    fn repair_failure_preserves_the_active_session_destination_and_partial_target() {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let active = root.path().join("abc123");
        save_healthy_contest(&active, "abc123");
        let active_before = std::fs::read(active.join(".atc/contest.toml")).unwrap();
        let destination = root.path().join("abc470");
        std::fs::create_dir(&destination).unwrap();
        let partial = destination.join("repair-partial.txt");
        let mut reporter = crate::ui::NullReporter;

        let error = repair_and_prepare_contest_switch_with(
            root.path(),
            &repair_request("abc470", destination.clone()),
            &mut reporter,
            |destination, _, _| {
                std::fs::write(destination.join("repair-partial.txt"), "kept")?;
                Err(io::Error::other("repair failed after mutation").into())
            },
        )
        .unwrap_err();

        assert!(error.to_string().contains("repair failed after mutation"));
        assert_eq!(std::fs::read_to_string(partial).unwrap(), "kept");
        assert_eq!(
            std::fs::read(active.join(".atc/contest.toml")).unwrap(),
            active_before
        );
    }

    #[test]
    fn ambiguous_workspace_mapping_remains_a_switch_error() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".atc-workspace.toml"),
            "version = 1\npaths = [\n  { pattern = \"^abc\", path = \"one\" },\n  { pattern = \"467$\", path = \"two\" }\n]\n",
        )
        .unwrap();

        let error = switch_error(root.path(), "abc467");

        assert!(error.destination.is_none());
        assert!(
            error
                .error
                .to_string()
                .contains("multiple workspace path rules")
        );
    }

    #[test]
    fn complete_contest_session_stops_and_joins_all_idle_workers() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        save_healthy_contest(root.path(), "abc123");
        let input = PreparedWatchInput::load(root.path(), Some("abc123")).unwrap();
        let session = ContestSession::start(input, &RunnerConfig::default(), &runs).unwrap();

        runs.retire_contest(session).unwrap();
    }

    #[test]
    fn closing_contest_view_preserves_registration_until_retirement() {
        let mut runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        save_healthy_contest(root.path(), "abc123");
        let input = PreparedWatchInput::load(root.path(), Some("abc123")).unwrap();
        let contest = input.contest.clone();
        let config = RunnerConfig::default();
        let session = ContestSession::start(input, &config, &runs).unwrap();
        let scope = session.run_generation.scope().clone();
        let context =
            || RunContext::new(root.path().to_path_buf(), &contest, config.clone(), None).unwrap();

        session.shutdown().unwrap();
        let worker = runs.worker().unwrap();
        assert_eq!(
            worker
                .register(context(), RunResults::default())
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        worker.invalidate_and_join(&scope).unwrap();
        let fresh = worker.register(context(), RunResults::default()).unwrap();
        assert_ne!(*fresh.scope(), scope);

        runs.shutdown().unwrap();
        assert!(matches!(runs.worker(), Err(error) if error.kind() == io::ErrorKind::BrokenPipe));
    }

    /// N2: after a Workspace watch stop passes its deadline, the surviving verifier keeps
    /// the runtime's watch slot. Entries through `WorkspaceRuns` must then fail with
    /// `WouldBlock` without building a run worker or a watcher, and succeed once it exits.
    fn expired_stop_blocks_workspace_runs_rebuild(first_entry: impl FnOnce(&mut Config)) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join(".atc-workspace.toml"), "version = 1\n").unwrap();
        let destination = root.join("abc480");
        let contest = Contest {
            contest_id: "abc480".into(),
            problems: vec![Problem {
                sample_count: 1,
                ..problem_for("abc480", "A")
            }],
        };
        workspace::save_metadata(&destination, &contest).unwrap();
        workspace::save_samples(
            &destination,
            &contest.problems[0],
            &[crate::model::Sample {
                input: "1\n".into(),
                output: "1\n".into(),
            }],
        )
        .unwrap();
        let source = destination.join("A.py");
        std::fs::write(&source, "print(0)\n").unwrap();

        let mut runs = WorkspaceRuns::default();
        let (entered, checking) = mpsc::channel();
        let (release, blocked) = mpsc::channel::<()>();
        let blocked = Mutex::new(blocked);
        let watcher = WorkspaceWatcher::start_in_slot_with_verifier_for_test(
            root,
            RunnerConfig::default(),
            runs.worker().unwrap().clone(),
            &runs.slot,
            Duration::from_millis(25),
            move |_, _| {
                let _ = entered.send(());
                let _ = blocked.lock().unwrap().recv_timeout(Duration::from_secs(8));
                Ok(())
            },
        )
        .unwrap();
        watcher.wait_initialized_for_test().unwrap();
        std::fs::write(&source, "print(1)\n").unwrap();
        watcher.notify_unsettled_for_test(&source).unwrap();
        checking.recv_timeout(Duration::from_secs(5)).unwrap();
        *runs.workspace_watcher.borrow_mut() = Some(watcher);

        // The entry from Home that cannot reuse the watcher stops it past the deadline.
        let mut config = Config::default();
        config.watch.cross_contest = true;
        first_entry(&mut config);
        assert!(runs.prepare_home_entry(&config).is_err());
        assert!(runs.workspace_watcher.borrow().is_none());
        assert!(runs.worker.get().is_none());

        let mut reopened = Config::default();
        reopened.watch.cross_contest = true;
        let mut changed = reopened.clone();
        changed.runner.timeout_seconds += 1.0;
        for entry in [&reopened, &changed, &config] {
            for _ in 0..4 {
                assert_eq!(
                    runs.prepare_home_entry(entry).unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                assert!(matches!(
                    runs.open_workspace_registration(root, &destination, &contest, &entry.runner),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock
                ));
                assert!(runs.workspace_watcher.borrow().is_none());
                assert!(runs.worker.get().is_none(), "no run worker was rebuilt");
            }
        }

        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while let Err(error) = runs.prepare_home_entry(&reopened) {
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
            assert!(std::time::Instant::now() < deadline, "{error}");
            thread::yield_now();
        }
        runs.open_workspace_registration(root, &destination, &contest, &reopened.runner)
            .unwrap();
        assert!(runs.workspace_watcher.borrow().is_some());
        assert_eq!(
            WorkspaceWatcher::ensure_available(&runs.slot)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        runs.shutdown().unwrap();
        WorkspaceWatcher::ensure_available(&runs.slot).unwrap();
    }

    #[test]
    fn n2_expired_stop_on_config_change_blocks_reopen_without_rebuilding() {
        expired_stop_blocks_workspace_runs_rebuild(|config| {
            config.runner.timeout_seconds += 2.0;
        });
    }

    #[test]
    fn n2_expired_stop_on_cross_contest_off_blocks_reopen_without_rebuilding() {
        expired_stop_blocks_workspace_runs_rebuild(|config| {
            config.watch.cross_contest = false;
        });
    }

    #[test]
    fn cross_contest_config_applies_at_entry_from_home_and_keeps_the_active_watcher() {
        use crate::settings::{SettingKey, SettingValue};
        let mut runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let config_path = root.path().join("global-config.toml");
        let entry = |id| {
            let destination = root.path().join(id);
            PreparedContestEntry {
                input: PreparedWatchInput::load(&destination, Some(id)).unwrap(),
                environment: ContestEnvironment::new(Config::load_from(&config_path).unwrap()),
            }
        };
        // A display switch inside a contest view, which keeps the running mode.
        let open = |runs: &WorkspaceRuns, id| {
            ContestSession::start_entry(entry(id), &app_context, runs).unwrap()
        };
        // An entry from Workspace Home, which applies the current Config.
        let open_from_home =
            |runs: &mut WorkspaceRuns, id| start_home_entry(entry(id), &app_context, runs).unwrap();
        save_healthy_contest(&root.path().join("abc483"), "abc483");
        save_healthy_contest(&root.path().join("abc480"), "abc480");
        let disabled = open(&runs, "abc483");
        assert!(disabled.watcher_thread.is_some());
        assert!(runs.workspace_watcher.borrow().is_none());
        let mut settings = crate::settings_store::SettingsStore::load(&config_path).unwrap();
        settings
            .document_mut()
            .set(SettingKey::WatchCrossContest, SettingValue::Bool(true))
            .unwrap();
        settings.save().unwrap();
        runs.retire_contest(disabled).unwrap();
        let switched = open(&runs, "abc480");
        assert!(switched.watcher_thread.is_some());
        assert!(runs.workspace_watcher.borrow().is_none());
        runs.return_home(switched).unwrap();

        let first = open_from_home(&mut runs, "abc483");
        let scope = first.run_generation.scope().clone();
        let results = first.results.clone();
        assert!(first.workspace_watched && first.watcher_thread.is_none());
        runs.retire_contest(first).unwrap();
        let mut settings = crate::settings_store::SettingsStore::load(&config_path).unwrap();
        settings
            .document_mut()
            .set(SettingKey::WatchCrossContest, SettingValue::Bool(false))
            .unwrap();
        settings.save().unwrap();
        let second = open(&runs, "abc480");
        assert!(second.workspace_watched && second.watcher_thread.is_none());
        let (generation, _) = runs
            .workspace_watcher
            .borrow()
            .as_ref()
            .unwrap()
            .attach_registration(
                &root.path().join("abc483"),
                &PreparedWatchInput::load(&root.path().join("abc483"), Some("abc483"))
                    .unwrap()
                    .contest,
            )
            .unwrap();
        assert_eq!(generation.scope(), &scope);
        runs.return_home(second).unwrap();
        // Home keeps both threads but ends the execution session.
        assert!(runs.workspace_watcher.borrow().is_some());
        let worker = Arc::downgrade(runs.worker.get().unwrap());
        assert!(results.attach(mpsc::channel().0).is_err());
        // The entry applies the Config saved while the contest was displayed.
        let reopened = open_from_home(&mut runs, "abc483");
        assert_ne!(reopened.run_generation.scope(), &scope);
        assert!(reopened.watcher_thread.is_some());
        assert!(runs.workspace_watcher.borrow().is_none());
        assert!(worker.upgrade().is_none(), "OFF rebuilds the run worker");
        runs.return_home(reopened).unwrap();
        runs.shutdown().unwrap();
    }

    #[test]
    fn production_return_home_orchestration_shuts_down_once_without_root_lifetime_cleanup() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        save_healthy_contest(root.path(), "abc123");
        let input = PreparedWatchInput::load(root.path(), Some("abc123")).unwrap();
        let session = ContestSession::start(input, &RunnerConfig::default(), &runs).unwrap();
        let shutdown_calls = std::cell::Cell::new(0);
        let mut location = RootLocation::Contest(session);
        let mut lifetime = RootLifetimeSpy::default();
        let mut refresh_frontend_state = Some(crate::tui::RefreshFrontendState::after_success(
            crate::tui::RefreshResumeState::default(),
        ));

        let root_exit = orchestrate_contest_frontend_exit(
            crate::tui::SessionExit::ReturnToWorkspaceHome,
            &mut location,
            &mut refresh_frontend_state,
            &mut lifetime,
            |session| {
                shutdown_calls.set(shutdown_calls.get() + 1);
                runs.retire_contest(session)
            },
        )
        .unwrap();

        assert!(root_exit.is_none());
        assert_eq!(shutdown_calls.get(), 1);
        assert!(matches!(location, RootLocation::WorkspaceHome));
        assert!(refresh_frontend_state.is_none());
        assert_eq!(lifetime.submission_stop, 0);
        assert_eq!(lifetime.submission_shutdown, 0);
        assert_eq!(lifetime.terminal_restore, 0);
        let reopened_input = PreparedWatchInput::load(root.path(), Some("abc123")).unwrap();
        let reopened =
            ContestSession::start(reopened_input, &RunnerConfig::default(), &runs).unwrap();
        runs.retire_contest(reopened).unwrap();
    }

    #[test]
    fn production_back_home_then_contest_entry_uses_fresh_auth() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let destination = root.path().join("abc508");
        save_healthy_contest(&destination, "abc508");
        let input = PreparedWatchInput::load(&destination, Some("abc508")).unwrap();
        let old_auth = SessionAuth::configured_for_test("REVEL_SESSION=back-home-auth-a");
        let session = ContestSession::start_entry_for_test(
            PreparedContestEntry {
                input,
                environment: ContestEnvironment::from_snapshots(Config::default(), old_auth),
            },
            &runs,
        )
        .unwrap();
        let mut location = RootLocation::Contest(session);
        let mut lifetime = RootLifetimeSpy::default();
        let mut refresh_frontend_state = None;

        assert!(
            orchestrate_contest_frontend_exit(
                crate::tui::SessionExit::ReturnToWorkspaceHome,
                &mut location,
                &mut refresh_frontend_state,
                &mut lifetime,
                |session| runs.retire_contest(session),
            )
            .unwrap()
            .is_none()
        );
        assert!(matches!(location, RootLocation::WorkspaceHome));

        let request = crate::tui::ContestSwitchRequest {
            mutation: crate::tui::ContestSwitchMutation::Open,
            contest_id: "abc508".to_string(),
            destination,
        };
        let mut reporter = crate::ui::NullReporter;
        let prepared = prepare_workspace_contest_entry_with(
            root.path(),
            &request,
            &mut reporter,
            || Ok(Config::default()),
            || AuthSnapshot::configured_for_test("REVEL_SESSION=back-home-auth-b"),
            |_, _, _, _, _| panic!("healthy contest must not be created"),
            |_, _, _, _| panic!("healthy contest must not be repaired"),
        )
        .unwrap();
        let app_context = AppContext::from_launch_root(root.path()).unwrap();
        let reopened = start_prepared_contest_entry(prepared, &app_context, &runs).unwrap();

        assert!(
            reopened
                .environment
                .auth
                .credential_matches_for_test("REVEL_SESSION=back-home-auth-b")
        );
        runs.retire_contest(reopened).unwrap();
    }

    #[test]
    fn production_return_home_orchestration_does_not_commit_home_on_shutdown_failure() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        save_healthy_contest(root.path(), "abc123");
        let input = PreparedWatchInput::load(root.path(), Some("abc123")).unwrap();
        let session = ContestSession::start(input, &RunnerConfig::default(), &runs).unwrap();
        let mut location = RootLocation::Contest(session);
        let lifecycle_calls = Arc::new(Mutex::new(Vec::new()));
        let shutdown_calls = Arc::clone(&lifecycle_calls);
        let mut lifetime = RootLifetimeSpy::default();
        let mut refresh_frontend_state = Some(crate::tui::RefreshFrontendState::after_success(
            crate::tui::RefreshResumeState::default(),
        ));

        let error = orchestrate_contest_frontend_exit(
            crate::tui::SessionExit::ReturnToWorkspaceHome,
            &mut location,
            &mut refresh_frontend_state,
            &mut lifetime,
            move |session| {
                shutdown_calls.lock().unwrap().push("contest shutdown");
                runs.retire_contest(session)?;
                Err(io::Error::other("injected contest shutdown failure"))
            },
        )
        .unwrap_err();

        assert_eq!(error.to_string(), "injected contest shutdown failure");
        assert_eq!(*lifecycle_calls.lock().unwrap(), ["contest shutdown"]);
        assert!(matches!(location, RootLocation::ContestShutdown));
        assert!(refresh_frontend_state.is_some());
        assert_eq!(lifetime.submission_stop, 0);
        assert_eq!(lifetime.submission_shutdown, 0);
        assert_eq!(lifetime.terminal_restore, 0);
    }

    struct PreparedProbe {
        dropped: Arc<AtomicBool>,
    }

    impl Drop for PreparedProbe {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }

    #[test]
    fn refresh_rebuild_orders_shutdown_apply_load_and_start() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let dropped = Arc::new(AtomicBool::new(false));
        let rebuilt = rebuild_contest_session_after_refresh(
            "old-session".to_string(),
            PreparedProbe {
                dropped: Arc::clone(&dropped),
            },
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: {
                    let order = Arc::clone(&order);
                    move |session| {
                        assert_eq!(session, "old-session");
                        order.lock().unwrap().push("shutdown-start");
                        order.lock().unwrap().push("shutdown-finished");
                        Ok(())
                    }
                },
                apply: {
                    let order = Arc::clone(&order);
                    move |_| {
                        assert_eq!(
                            order.lock().unwrap().last().copied(),
                            Some("shutdown-finished")
                        );
                        order.lock().unwrap().push("apply");
                        Ok(())
                    }
                },
                load: {
                    let order = Arc::clone(&order);
                    move |destination, contest_id| {
                        assert_eq!(destination, Path::new("abc123"));
                        assert_eq!(contest_id, "abc123");
                        order.lock().unwrap().push("load");
                        Ok("loaded")
                    }
                },
                start: {
                    let order = Arc::clone(&order);
                    move |input| {
                        assert_eq!(input, "loaded");
                        order.lock().unwrap().push("start");
                        Ok("new-session".to_string())
                    }
                },
            },
        )
        .unwrap();

        assert_eq!(rebuilt.session, "new-session");
        assert_eq!(rebuilt.frontend_state.error(), None);
        assert_eq!(
            *order.lock().unwrap(),
            [
                "shutdown-start",
                "shutdown-finished",
                "apply",
                "load",
                "start"
            ]
        );
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn refresh_shutdown_failure_drops_prepared_data_without_applying() {
        let dropped = Arc::new(AtomicBool::new(false));
        let apply_called = Arc::new(AtomicBool::new(false));
        let error = rebuild_contest_session_after_refresh(
            (),
            PreparedProbe {
                dropped: Arc::clone(&dropped),
            },
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: |_| Err(io::Error::other("worker join failed")),
                apply: {
                    let apply_called = Arc::clone(&apply_called);
                    move |_| {
                        apply_called.store(true, Ordering::Release);
                        Ok(())
                    }
                },
                load: |_, _| Ok(()),
                start: |_| Ok(()),
            },
        )
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("contest session shutdown failed before refresh apply")
        );
        assert!(error.to_string().contains("worker join failed"));
        assert!(!apply_called.load(Ordering::Acquire));
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn refresh_apply_failure_recovers_a_fresh_session_and_reopens_failed_modal() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let rebuilt = rebuild_contest_session_after_refresh(
            "old",
            (),
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: {
                    let order = Arc::clone(&order);
                    move |_| {
                        order.lock().unwrap().push("shutdown");
                        Ok(())
                    }
                },
                apply: {
                    let order = Arc::clone(&order);
                    move |_| {
                        order.lock().unwrap().push("apply");
                        Err(io::Error::other("replacement rolled back").into())
                    }
                },
                load: {
                    let order = Arc::clone(&order);
                    move |_, _| {
                        order.lock().unwrap().push("recovery-load");
                        Ok("recovered")
                    }
                },
                start: {
                    let order = Arc::clone(&order);
                    move |_| {
                        order.lock().unwrap().push("recovery-start");
                        Ok("new")
                    }
                },
            },
        )
        .unwrap();

        assert_eq!(rebuilt.session, "new");
        assert!(
            rebuilt
                .frontend_state
                .error()
                .unwrap()
                .contains("replacement rolled back")
        );
        assert_eq!(
            *order.lock().unwrap(),
            ["shutdown", "apply", "recovery-load", "recovery-start"]
        );
    }

    #[test]
    fn refresh_apply_and_recovery_failures_preserve_both_contexts() {
        let load_error = rebuild_contest_session_after_refresh(
            (),
            (),
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: |_| Ok(()),
                apply: |_| Err(io::Error::other("apply primary").into()),
                load: |_, _| Err(io::Error::other("recovery load secondary").into()),
                start: |_: ()| Ok(()),
            },
        )
        .unwrap_err();
        assert!(load_error.to_string().contains("apply primary"));
        assert!(load_error.to_string().contains("recovery load secondary"));

        let start_error = rebuild_contest_session_after_refresh(
            (),
            (),
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: |_| Ok(()),
                apply: |_| Err(io::Error::other("apply primary").into()),
                load: |_, _| Ok(()),
                start: |_| Err(io::Error::other("recovery start secondary")),
            },
        )
        .unwrap_err();
        assert!(start_error.to_string().contains("apply primary"));
        assert!(start_error.to_string().contains("recovery start secondary"));
    }

    #[test]
    fn successful_refresh_with_reload_or_start_failure_is_fatal_with_phase_context() {
        let load_error = rebuild_contest_session_after_refresh(
            (),
            (),
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: |_| Ok(()),
                apply: |_| Ok(()),
                load: |_, _| Err(io::Error::other("new metadata unreadable").into()),
                start: |_: ()| Ok(()),
            },
        )
        .unwrap_err();
        assert!(
            load_error
                .to_string()
                .contains("refresh installed but refreshed session could not be loaded")
        );
        assert!(load_error.to_string().contains("new metadata unreadable"));

        let start_error = rebuild_contest_session_after_refresh(
            (),
            (),
            Path::new("abc123"),
            "abc123",
            crate::tui::RefreshResumeState::default(),
            RefreshRebuildHooks {
                shutdown: |_| Ok(()),
                apply: |_| Ok(()),
                load: |_, _| Ok(()),
                start: |_| Err(io::Error::other("watcher startup failed")),
            },
        )
        .unwrap_err();
        assert!(
            start_error
                .to_string()
                .contains("refresh installed but refreshed session could not start")
        );
        assert!(start_error.to_string().contains("watcher startup failed"));
    }

    #[test]
    fn poisoned_prepared_refresh_handoff_fails_closed() {
        let prepared: Arc<Mutex<Option<PreparedRefresh>>> = Arc::new(Mutex::new(None));
        let poison = Arc::clone(&prepared);
        let _ = thread::spawn(move || {
            let _guard = poison.lock().unwrap();
            panic!("poison prepared refresh handoff");
        })
        .join();

        let check = prepared_refresh_check(prepared);
        assert!(check().unwrap_err().contains("poisoned"));
    }

    #[test]
    fn frontend_channel_borrow_survives_active_worker_shutdown_and_precedes_discard() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let old_destination = root.path().join("abc123");
        save_healthy_contest(&old_destination, "abc123");
        let input = PreparedWatchInput::load(&old_destination, Some("abc123")).unwrap();

        let (message_tx, message_rx) = mpsc::channel();
        let watcher_thread = start_watcher(
            &input.destination,
            &input.contest,
            DebuggedSource::default(),
            message_tx.clone(),
        )
        .unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (published_tx, published_rx) = mpsc::channel();
        let attempt_messages = message_tx.clone();
        let run_generation = RunGeneration::new(&input.contest.contest_id);
        let target = run_generation
            .scope()
            .target(&input.contest.problems[0].task_id);
        let run_worker = RunWorker::start_with_test_attempt(
            run_generation.scope().clone(),
            message_tx.clone(),
            move |request, completion_tx| {
                let started_tx = started_tx.clone();
                let published_tx = published_tx.clone();
                let attempt_messages = attempt_messages.clone();
                crate::commands::attempt_executor::spawn_with(
                    request.clone(),
                    completion_tx,
                    move |cancellation| {
                        started_tx.send(()).unwrap();
                        while !cancellation.is_requested() {
                            thread::yield_now();
                        }

                        let published = attempt_messages
                            .send(Message::RunEvent {
                                run_id: request.run_id,
                                target: request.target,
                                event: TestEvent::NoSamples,
                            })
                            .is_ok();
                        published_tx.send(published).unwrap();

                        crate::attempt::run_attempt(&cancellation, |is_cancelled| {
                            assert!(is_cancelled());
                            Err(AppError::from(crate::attempt::clean_cancellation_io_error()))
                        })
                    },
                )
            },
        )
        .unwrap();
        let run_tx = run_worker.sender();
        let mut detail_analysis_worker = DetailAnalysisWorker::start().unwrap();
        let detail_analysis_tx = detail_analysis_worker.request_sender();
        let detail_analysis_rx = detail_analysis_worker.take_result_receiver();
        let old_probe_tx = message_tx.clone();
        drop(message_tx);

        assert!(runs.worker.set(Arc::new(run_worker)).is_ok());
        let session = ContestSession {
            watcher_thread: Some(watcher_thread),
            workspace_watched: false,
            detail_analysis_worker: Some(detail_analysis_worker),
            run_generation,
            results: RunResults::from(old_probe_tx.clone()),
            initial_run_view: None,
            message_tx: old_probe_tx.clone(),
            environment: ContestEnvironment::new(Config::default()),
            input,
            message_rx,
            run_tx,
            detail_analysis_tx,
            detail_analysis_rx,
            shutdown_probe: None,
        };
        session
            .run_tx
            .send(RunWorkerCommand::Run(RunRequest {
                source_lifetime: Default::default(),
                issued_at: std::time::Instant::now(),
                hold: None,
                run_id: 1,
                target,
                source: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
                debug: false,
                kind: RunKind::Samples,
            }))
            .unwrap();
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        // This borrowed view represents the endpoint access held by tui::run. Ending the
        // frontend borrow must not disconnect any session channel before shutdown begins.
        {
            let _frontend_channels = session.channels();
        }

        runs.retire_contest(session).unwrap();
        assert!(published_rx.recv_timeout(Duration::from_secs(1)).unwrap());

        let fresh_destination = root.path().join("abc467");
        save_healthy_contest(&fresh_destination, "abc467");
        let fresh_input = PreparedWatchInput::load(&fresh_destination, Some("abc467")).unwrap();
        let fresh_session =
            ContestSession::start(fresh_input, &RunnerConfig::default(), &runs).unwrap();

        assert!(
            old_probe_tx
                .send(Message::SourceChanged {
                    problem: 0,
                    path: old_destination.join("A.cpp"),
                    name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
                    detected_at: std::time::Instant::now(),
                })
                .is_err()
        );
        assert!(matches!(
            fresh_session.message_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        fresh_session.shutdown().unwrap();
    }

    #[test]
    fn partial_new_session_startup_failure_cleans_started_workers() {
        let runs = WorkspaceRuns::default();
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("abc123");
        save_healthy_contest(&destination, "abc123");
        let input = PreparedWatchInput::load(&destination, Some("abc123")).unwrap();

        let error =
            match ContestSession::start_with_hook(input, &RunnerConfig::default(), &runs, |stage| {
                if stage == SessionStartStage::RunWorkerStarted {
                    Err(io::Error::other("injected detail startup failure"))
                } else {
                    Ok(())
                }
            }) {
                Ok(_) => panic!("injected partial startup must fail"),
                Err(error) => error,
            };

        assert!(
            error
                .to_string()
                .contains("injected detail startup failure")
        );
        // On Windows this rename also proves the filesystem watcher released its directory.
        std::fs::rename(&destination, root.path().join("released")).unwrap();
    }

    #[test]
    fn sends_only_existing_exact_sources_and_keeps_metadata_positions() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("B"), problem("A")],
        };
        let watched_sources = ContestSources::new(temp.path(), &contest);
        let b_cpp = temp.path().join("B.cpp");
        let a_py = temp.path().join("A.py");
        let helper = temp.path().join("A_brute.py");
        let nested = temp.path().join("nested").join("A.cpp");
        std::fs::create_dir(temp.path().join("nested")).unwrap();
        for path in [&b_cpp, &a_py, &helper, &nested] {
            std::fs::write(path, "source").unwrap();
        }
        let (tx, rx) = mpsc::channel();

        assert!(send_source_changes(
            detected(vec![helper, nested, b_cpp.clone(), a_py.clone()]),
            &watched_sources,
            |_| {},
            &tx,
        ));

        let messages: Vec<_> = rx.try_iter().collect();
        assert_eq!(messages.len(), 2);
        assert!(matches!(
            &messages[0],
            Message::SourceChanged { problem: 0, path, name, .. }
                if path == &b_cpp && name.language() == crate::language::Language::Cpp
        ));
        assert!(matches!(
            &messages[1],
            Message::SourceChanged { problem: 1, path, name, .. }
                if path == &a_py && name.language() == crate::language::Language::Python
        ));
    }

    #[test]
    fn prebuilt_mapping_recognizes_a_source_created_later() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".to_string(),
            problems: vec![problem("A")],
        };
        let watched_sources = ContestSources::new(temp.path(), &contest);
        let source = temp.path().join("A.py");
        assert!(!source.exists());
        std::fs::write(&source, "source").unwrap();
        let (tx, rx) = mpsc::channel();

        assert!(send_source_changes(
            detected(vec![source.clone()]),
            &watched_sources,
            |_| {},
            &tx,
        ));

        assert!(matches!(
            rx.try_recv().unwrap(),
            Message::SourceChanged { problem: 0, path, name, .. }
                if path == source && name.language() == crate::language::Language::Python
        ));
    }

    fn detected(paths: Vec<std::path::PathBuf>) -> Vec<watcher::DetectedPath> {
        let detected_at = std::time::Instant::now();
        paths
            .into_iter()
            .map(|path| watcher::DetectedPath { path, detected_at })
            .collect()
    }

    #[test]
    fn a_reported_save_carries_its_own_detection_time() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".into(),
            problems: vec![problem("A"), problem("B")],
        };
        let sources = ContestSources::new(temp.path(), &contest);
        let first = std::time::Instant::now();
        let later = first + Duration::from_millis(7);
        let changed = [("A.py", first), ("B.py", later)].map(|(file, detected_at)| {
            let path = temp.path().join(file);
            std::fs::write(&path, "source").unwrap();
            watcher::DetectedPath { path, detected_at }
        });
        let (tx, rx) = mpsc::channel();
        assert!(send_source_changes(changed.into(), &sources, |_| {}, &tx));
        let times: Vec<_> = rx
            .try_iter()
            .map(|message| match message {
                Message::SourceChanged {
                    problem,
                    detected_at,
                    ..
                } => (problem, detected_at),
                other => panic!("unexpected message {other:?}"),
            })
            .collect();
        assert_eq!(times, [(0, first), (1, later)]);
    }

    /// What `send_source_changes` reported, as `(changed?, problem, file name)`.
    fn source_messages(rx: &mpsc::Receiver<Message>) -> Vec<(bool, usize, String)> {
        rx.try_iter()
            .map(|message| match message {
                Message::SourceChanged {
                    problem,
                    path,
                    name,
                    ..
                } => {
                    assert_eq!(path.file_name().unwrap(), name.file_name());
                    (true, problem, name.file_name().to_owned())
                }
                Message::SourceRemoved {
                    problem,
                    path,
                    name,
                } => {
                    assert_eq!(path.file_name().unwrap(), name.file_name());
                    (false, problem, name.file_name().to_owned())
                }
                other => panic!("unexpected message {other:?}"),
            })
            .collect()
    }

    #[test]
    fn sources_are_recognized_by_name_without_registration() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".into(),
            problems: vec![problem("A"), problem("A.2"), problem("D")],
        };
        // Built before any file exists: nothing is registered per file.
        let sources = ContestSources::new(temp.path(), &contest);
        let files = [
            "D.cpp",
            "D.2.cpp",
            "D.retry.py",
            "A.2.cpp",
            "A.2.3.py",
            "A.3.cpp",
            "D_gen.py",
            "A.2_gen.py",
            "D.cpp~",
            "D.2.cpp.tmp",
            ".D.2.cpp.swp",
            "#D.2.cpp#",
            "E.2.cpp",
            "D.retry.v2.cpp",
        ];
        for file in files {
            std::fs::write(temp.path().join(file), "source").unwrap();
        }
        std::fs::create_dir(temp.path().join("D.4.cpp")).unwrap();
        std::fs::create_dir(temp.path().join("nested")).unwrap();
        std::fs::write(temp.path().join("nested").join("D.2.cpp"), "source").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("D.2.cpp"), "source").unwrap();
        let mut paths: Vec<_> = files.iter().map(|file| temp.path().join(file)).collect();
        paths.extend([
            temp.path().join("D.3.cpp"),
            temp.path().join("D.4.cpp"),
            temp.path().join("nested").join("D.2.cpp"),
            elsewhere.path().join("D.2.cpp"),
        ]);
        let (tx, rx) = mpsc::channel();

        assert!(send_source_changes(detected(paths), &sources, |_| {}, &tx));

        assert_eq!(
            source_messages(&rx),
            [
                (true, 2, "D.cpp".into()),
                (true, 2, "D.2.cpp".into()),
                (true, 2, "D.retry.py".into()),
                (true, 1, "A.2.cpp".into()),
                (true, 1, "A.2.3.py".into()),
                (true, 0, "A.3.cpp".into()),
                // Missing, or an entry that cannot run: a removal, which clears only a
                // selection of that same file.
                (false, 2, "D.3.cpp".into()),
                (false, 2, "D.4.cpp".into()),
            ]
        );
    }

    #[test]
    fn a_stress_helper_alias_or_a_link_is_never_reported_as_a_save() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".into(),
            problems: vec![problem("A"), problem("A.2")],
        };
        let sources = ContestSources::new(temp.path(), &contest);
        std::fs::write(temp.path().join("A.py"), "print(1)").unwrap();
        let alias = temp.path().join("A.2_GEN.py");
        std::fs::write(&alias, "print(1)").unwrap();
        let ignores_case = temp.path().join("A.2_gen.py").is_file();
        let mut paths = vec![alias];
        let link = temp.path().join("A.link.py");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(temp.path().join("A.py"), &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(temp.path().join("A.py"), &link);
        match linked {
            Ok(()) => paths.push(link),
            Err(error) => eprintln!("skipped the symlink case: {error}"),
        }
        let linked = paths.len() == 2;
        let (tx, rx) = mpsc::channel();

        assert!(send_source_changes(detected(paths), &sources, |_| {}, &tx));

        let mut expected = vec![(!ignores_case, 0, "A.2_GEN.py".to_owned())];
        if linked {
            expected.push((false, 0, "A.link.py".into()));
        }
        assert_eq!(source_messages(&rx), expected);
    }

    /// Reads real notifications until `done` holds for everything reported so far.
    fn watched_messages(
        watcher: &crate::watcher::FileWatcher,
        sources: &ContestSources,
        done: impl Fn(&[(bool, usize, String)]) -> bool,
    ) -> Vec<(bool, usize, String)> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while !done(&seen) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "notifications so far: {seen:?}");
            if let Some(paths) = watcher
                .next_batch_timeout_with_cancel(remaining, &|| false)
                .unwrap()
            {
                let (tx, rx) = mpsc::channel();
                assert!(send_source_changes(paths, sources, |_| {}, &tx));
                seen.extend(source_messages(&rx));
            }
        }
        seen
    }

    #[test]
    fn real_watcher_reports_new_renamed_and_deleted_alternate_sources() {
        let temp = tempfile::tempdir().unwrap();
        let contest = Contest {
            contest_id: "contest".into(),
            problems: vec![problem("A"), problem("D")],
        };
        let sources = ContestSources::new(temp.path(), &contest);
        let watcher = crate::watcher::FileWatcher::new(temp.path()).unwrap();
        // Wait until the watch delivers, using a source save as the probe.
        std::fs::write(temp.path().join("D.cpp"), "probe").unwrap();
        watched_messages(&watcher, &sources, |seen| {
            seen.contains(&(true, 1, "D.cpp".into()))
        });

        // Created after the watch started, by an editor's atomic save.
        let staged = temp.path().join("D.2.cpp.atc-test-tmp");
        std::fs::write(&staged, "int main() {}").unwrap();
        std::fs::rename(&staged, temp.path().join("D.2.cpp")).unwrap();
        let seen = watched_messages(&watcher, &sources, |seen| {
            seen.contains(&(true, 1, "D.2.cpp".into()))
        });
        assert!(
            seen.iter().all(|(_, _, file)| file == "D.2.cpp"),
            "{seen:?}"
        );

        // Two saves of the same file and a save of another source.
        std::fs::write(temp.path().join("D.2.cpp"), "int main() { return 0; }").unwrap();
        std::fs::write(temp.path().join("D.2.cpp"), "int main() { return 0; }\n").unwrap();
        std::fs::write(temp.path().join("A.retry.py"), "print(1)").unwrap();
        let seen = watched_messages(&watcher, &sources, |seen| {
            seen.contains(&(true, 1, "D.2.cpp".into()))
                && seen.contains(&(true, 0, "A.retry.py".into()))
        });
        assert!(seen.iter().all(|(changed, _, _)| *changed), "{seen:?}");

        // Renamed: the old name is removed and the new name is a save.
        std::fs::rename(temp.path().join("D.2.cpp"), temp.path().join("D.retry.cpp")).unwrap();
        let seen = watched_messages(&watcher, &sources, |seen| {
            seen.contains(&(false, 1, "D.2.cpp".into()))
                && seen.contains(&(true, 1, "D.retry.cpp".into()))
        });
        assert!(!seen.contains(&(true, 1, "D.2.cpp".into())), "{seen:?}");

        // Deleted.
        std::fs::remove_file(temp.path().join("D.retry.cpp")).unwrap();
        let seen = watched_messages(&watcher, &sources, |seen| {
            seen.contains(&(false, 1, "D.retry.cpp".into()))
        });
        assert!(!seen.iter().any(|(changed, _, _)| *changed), "{seen:?}");
    }

    #[test]
    fn real_watcher_delete_and_rename_away_emit_removal_then_recreation_emits_change() {
        for rename in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("A.py");
            std::fs::write(&source, "pass").unwrap();
            let contest = Contest {
                contest_id: "contest".into(),
                problems: vec![problem("A")],
            };
            let watched = ContestSources::new(temp.path(), &contest);
            let watcher = crate::watcher::FileWatcher::new(temp.path()).unwrap();
            let ready = temp.path().join("ready.tmp");
            std::fs::write(&ready, "ready").unwrap();
            // FSEvents can report the directory and the original source before
            // the probe. Wait for the probe itself under the watched lexical root.
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            let mut seen = Vec::new();
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "readiness event must be reported under the watched lexical root: {seen:?}"
                );
                if let Some(paths) = watcher
                    .next_batch_timeout_with_cancel(remaining, &|| false)
                    .unwrap()
                {
                    if paths.iter().any(|changed| *changed == ready) {
                        break;
                    }
                    seen.extend(paths);
                }
            }
            if rename {
                std::fs::rename(&source, temp.path().join("away.py")).unwrap();
            } else {
                std::fs::remove_file(&source).unwrap();
            }
            let paths = watcher
                .next_batch_timeout_with_cancel(Duration::from_secs(3), &|| false)
                .unwrap()
                .expect("a real removal notification");
            assert!(
                paths.iter().any(|changed| *changed == source),
                "rename={rename}: {paths:?}"
            );
            let (tx, rx) = mpsc::channel();
            assert!(send_source_changes(paths, &watched, |_| {}, &tx));
            assert!(matches!(rx.try_recv().unwrap(),
                Message::SourceRemoved { problem: 0, path, name }
                if path == source && name.language() == crate::language::Language::Python));
            assert!(rx.try_recv().is_err());

            std::fs::write(&source, "print(1)").unwrap();
            let paths = watcher
                .next_batch_timeout_with_cancel(Duration::from_secs(3), &|| false)
                .unwrap()
                .expect("a real recreation notification");
            assert!(send_source_changes(paths, &watched, |_| {}, &tx));
            assert!(matches!(rx.try_recv().unwrap(),
                Message::SourceChanged { problem: 0, path, name, .. }
                if path == source && name.language() == crate::language::Language::Python));
        }
    }

    #[test]
    fn watcher_thread_stop_joins_the_thread() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = Arc::clone(&shutdown);
        let handle = thread::spawn(move || {
            while !thread_shutdown.load(Ordering::Acquire) {
                thread::yield_now();
            }
            Ok(())
        });
        let worker = WatcherThread {
            shutdown,
            handle: Some(handle),
        };

        worker.stop().unwrap();
    }

    #[test]
    fn watcher_thread_panic_is_an_error() {
        let (tx, rx) = mpsc::channel();
        let worker = WatcherThread {
            shutdown: Arc::new(AtomicBool::new(false)),
            handle: Some(thread::spawn(move || {
                run_watcher_guarded(tx, || panic!("watcher panic"))
            })),
        };

        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            Message::WatcherFailed(error) if error.to_string().contains("panicked")
        ));

        let error = worker.stop().unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert!(error.to_string().contains("panicked"));
    }

    #[test]
    fn full_tui_cleanup_joins_workers_before_restoring_terminal() {
        struct CleanupRootLifetime {
            cancelled: Arc<AtomicBool>,
            worker: Option<thread::JoinHandle<()>>,
            order: Arc<Mutex<Vec<&'static str>>>,
        }

        impl RootLifetimeOperations for CleanupRootLifetime {
            fn request_stop_submissions(&mut self) {
                self.cancelled.store(true, Ordering::Release);
            }

            fn shutdown_submissions(&mut self) -> io::Result<()> {
                self.worker.take().unwrap().join().unwrap();
                self.order.lock().unwrap().push("submission joined");
                Err(io::Error::other("join reported an error"))
            }

            fn restore_terminal(&mut self) -> io::Result<()> {
                self.order.lock().unwrap().push("terminal restored");
                Ok(())
            }
        }

        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let (ready_tx, ready_rx) = mpsc::channel();
        let order = Arc::new(Mutex::new(Vec::new()));
        let worker_order = Arc::clone(&order);
        let worker = thread::spawn(move || {
            ready_tx.send(()).unwrap();
            while !worker_cancelled.load(Ordering::Acquire) {
                thread::yield_now();
            }
            worker_order.lock().unwrap().push("worker stopped");
        });
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let session_order = Arc::clone(&order);
        let mut root_lifetime = CleanupRootLifetime {
            cancelled,
            worker: Some(worker),
            order: Arc::clone(&order),
        };
        let cleanup = run_tui_cleanup(&mut root_lifetime, || {
            session_order.lock().unwrap().push("contest joined");
            Ok(())
        });

        assert!(cleanup.submission_workers.is_err());
        assert!(cleanup.contest_session.is_ok());
        assert!(cleanup.terminal_restore.is_ok());
        assert_eq!(
            *order.lock().unwrap(),
            [
                "worker stopped",
                "submission joined",
                "contest joined",
                "terminal restored"
            ]
        );
    }

    #[test]
    fn terminal_operation_error_remains_primary_when_cleanup_also_fails() {
        let error = combine_primary_and_cleanup_results(
            Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "terminal input failed",
            )),
            [
                (
                    "terminal restoration",
                    Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "mouse reset failed",
                    )),
                ),
                ("worker shutdown", Ok(())),
            ],
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(error.to_string().starts_with("terminal input failed;"));
        assert!(
            error
                .to_string()
                .contains("terminal restoration also failed")
        );
        assert!(error.to_string().contains("mouse reset failed"));
        assert_eq!(
            std::error::Error::source(&error).unwrap().to_string(),
            "terminal input failed"
        );
    }

    #[test]
    fn cleanup_failure_is_returned_after_successful_terminal_run() {
        let error = combine_primary_and_cleanup_results(
            Ok(()),
            [
                ("terminal restoration", Ok(())),
                (
                    "worker shutdown",
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "worker did not stop",
                    )),
                ),
            ],
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(error.to_string(), "worker did not stop");
    }

    #[test]
    fn multiple_cleanup_failures_are_all_reported_in_execution_order() {
        let error = combine_primary_and_cleanup_results(
            Ok(()),
            [
                (
                    "terminal restoration",
                    Err(io::Error::other("cursor restore failed")),
                ),
                (
                    "worker shutdown",
                    Err(io::Error::other("worker join failed")),
                ),
            ],
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            error.to_string(),
            "terminal restoration failed: cursor restore failed; worker shutdown also failed: worker join failed"
        );
    }

    mod workspace_home_lifecycle {
        use super::*;

        struct Home {
            root: tempfile::TempDir,
            context: AppContext,
            runs: WorkspaceRuns,
            config: Config,
        }

        impl Home {
            fn new() -> Self {
                let root = tempfile::tempdir().unwrap();
                write_empty_workspace(root.path());
                save_healthy_contest(&root.path().join("abc483"), "abc483");
                save_healthy_contest(&root.path().join("abc480"), "abc480");
                Self {
                    context: AppContext::from_launch_root(root.path()).unwrap(),
                    root,
                    runs: WorkspaceRuns::default(),
                    config: Config::parse("[watch]\ncross_contest = true\n").unwrap(),
                }
            }

            fn open(&mut self, id: &str) -> io::Result<ContestSession> {
                let destination = self.root.path().join(id);
                start_home_entry(
                    PreparedContestEntry {
                        input: PreparedWatchInput::load(&destination, Some(id)).unwrap(),
                        environment: ContestEnvironment::new(self.config.clone()),
                    },
                    &self.context,
                    &mut self.runs,
                )
            }

            fn watcher<T>(&self, read: impl FnOnce(&WorkspaceWatcher) -> T) -> T {
                read(self.runs.workspace_watcher.borrow().as_ref().unwrap())
            }

            fn thread(&self) -> std::thread::ThreadId {
                self.watcher(WorkspaceWatcher::thread_id_for_test)
            }

            fn worker(&self) -> std::sync::Weak<RunWorker> {
                Arc::downgrade(self.runs.worker.get().unwrap())
            }

            /// Saves `id`'s source and waits until the watcher has handled its delivery.
            fn save(&self, id: &str, content: &str) -> u64 {
                std::fs::write(self.root.path().join(id).join("A.py"), content).unwrap();
                self.watcher(|watcher| {
                    watcher.settle_native_for_test(self.root.path()).unwrap();
                    watcher.saves().accepted_sequence()
                })
            }
        }

        #[test]
        fn return_home_keeps_the_watcher_and_worker_and_reopen_starts_a_new_session() {
            let mut home = Home::new();
            let first = home.open("abc483").unwrap();
            let (thread, worker) = (home.thread(), home.worker());
            let (scope, results) = (first.run_generation.scope().clone(), first.results.clone());
            home.watcher(WorkspaceWatcher::wait_initialized_for_test)
                .unwrap();
            let indexed = home.watcher(|watcher| watcher.status().indexed);
            let before = home.save("abc480", "print(1)\n");
            assert!(before >= 1);
            home.runs.return_home(first).unwrap();
            assert!(
                !results.is_registered(),
                "Home discards the session's results"
            );
            assert!(home.watcher(|watcher| watcher.saves().latest_after(0).0.is_none()));
            assert_eq!(
                home.save("abc480", "print(2)\n"),
                before,
                "Home runs nothing"
            );

            let reopened = home.open("abc483").unwrap();
            assert_eq!(home.thread(), thread, "reopen does not initialize again");
            assert!(std::sync::Weak::ptr_eq(&home.worker(), &worker));
            assert_eq!(home.watcher(|watcher| watcher.status().indexed), indexed);
            assert_ne!(reopened.run_generation.scope(), &scope);
            assert!(reopened.workspace_watched);
            assert_eq!(home.runs.saves_from.get(), before);
            assert_eq!(home.save("abc480", "print(3)\n"), before + 1);
            // A display switch inside the view keeps the session.
            let switched = home.runs.retire_contest(reopened);
            switched.unwrap();
            home.runs.shutdown().unwrap();
            assert!(home.runs.workspace_watcher.borrow().is_none());
            assert!(worker.upgrade().is_none(), "quit joins the worker");
        }

        #[test]
        fn home_entry_rebuilds_for_a_changed_runner_or_an_ended_watcher_or_worker() {
            let mut home = Home::new();
            let session = home.open("abc483").unwrap();
            home.runs.return_home(session).unwrap();
            let thread = home.thread();

            home.config.runner.timeout_seconds += 1.0;
            let session = home.open("abc483").unwrap();
            assert_ne!(home.thread(), thread, "a changed Runner Config rebuilds");
            home.runs.return_home(session).unwrap();

            let thread = home.thread();
            home.watcher(WorkspaceWatcher::request_stop);
            while !home.watcher(WorkspaceWatcher::is_finished) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let session = home.open("abc483").unwrap();
            assert_ne!(home.thread(), thread, "an ended watcher is not reused");
            home.runs.return_home(session).unwrap();

            let (thread, worker) = (home.thread(), home.worker());
            worker.upgrade().unwrap().request_stop();
            let session = home.open("abc483").unwrap();
            assert_ne!(home.thread(), thread);
            assert!(worker.upgrade().is_none(), "an ended worker is replaced");
            home.runs.return_home(session).unwrap();
            home.runs.shutdown().unwrap();
        }

        /// Workspace Home, re-Open, a Config rebuild and quit while contests are still being
        /// indexed in the background. Each Open waits only for its own contest.
        #[test]
        fn home_rebuild_and_quit_during_background_initialization() {
            let mut home = Home::new();
            for number in 100..160 {
                let id = format!("abc{number}");
                save_healthy_contest(&home.root.path().join(&id), &id);
            }
            let session = home.open("abc483").unwrap();
            home.runs.return_home(session).unwrap();
            let thread = home.thread();
            // Possibly not indexed yet: the open indexes it first.
            let session = home.open("abc159").unwrap();
            assert_eq!(home.thread(), thread, "the initializing watcher is kept");
            home.runs.return_home(session).unwrap();

            home.config.runner.timeout_seconds += 1.0;
            let session = home.open("abc480").unwrap();
            assert_ne!(home.thread(), thread, "a changed Runner Config rebuilds");
            let first = home.save("abc480", "print(1)\n");
            assert_eq!(first, 1, "the new watcher admits the save");
            home.runs.return_home(session).unwrap();

            // Quit right after an Open that started a new initialization.
            home.config.runner.timeout_seconds += 1.0;
            let session = home.open("abc100").unwrap();
            let worker = home.worker();
            let quit = home.runs.shutdown();
            let view = session.shutdown();
            quit.unwrap();
            view.unwrap();
            assert!(home.runs.workspace_watcher.borrow().is_none());
            assert!(worker.upgrade().is_none(), "quit joins the worker");
        }

        #[test]
        fn a_failed_home_entry_leaves_the_watcher_suspended() {
            let mut home = Home::new();
            let session = home.open("abc483").unwrap();
            home.runs.return_home(session).unwrap();
            let thread = home.thread();
            let before = home.save("abc480", "print(1)\n");
            // Prepared, then deleted before the entry is started.
            let destination = home.root.path().join("abc480");
            let entry = PreparedContestEntry {
                input: PreparedWatchInput::load(&destination, Some("abc480")).unwrap(),
                environment: ContestEnvironment::new(home.config.clone()),
            };
            std::fs::remove_dir_all(&destination).unwrap();
            assert!(start_home_entry(entry, &home.context, &mut home.runs).is_err());
            assert_eq!(home.thread(), thread);
            assert_eq!(home.save("abc483", "print(2)\n"), before, "still in Home");
            let session = home.open("abc483").unwrap();
            assert_eq!(home.save("abc483", "print(3)\n"), before + 1);
            home.runs.return_home(session).unwrap();
            home.runs.shutdown().unwrap();
        }
    }
}
