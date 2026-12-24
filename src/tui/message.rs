use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::language::Language;
use crate::model::Sample;
use crate::source_name::SourceName;
use crate::stress::CandidateFailureKind;

pub type RunId = u64;

// In-flight requests retain the token, so a live generation cannot be reused.
#[derive(Debug, Clone)]
struct GenerationToken(Arc<()>);

type SourceRunLifetimes = Mutex<HashMap<(Arc<str>, String), Weak<Mutex<bool>>>>;

/// All live requests for a source share this flag until the source is removed.
#[derive(Debug, Clone)]
pub(crate) struct SourceRunLifetime(Arc<Mutex<bool>>);

impl PartialEq for SourceRunLifetime {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SourceRunLifetime {}

#[cfg(test)]
impl Default for SourceRunLifetime {
    fn default() -> Self {
        static FIXTURE: std::sync::OnceLock<Arc<Mutex<bool>>> = std::sync::OnceLock::new();
        Self(FIXTURE.get_or_init(Arc::default).clone())
    }
}

impl SourceRunLifetime {
    pub(crate) fn is_retired(&self) -> bool {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn start<T>(&self, spawn: impl FnOnce() -> T) -> Option<T> {
        let retired = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *retired {
            return None;
        }
        let started = spawn();
        drop(retired);
        Some(started)
    }
}

/// Holds back the start of normal tests of one source, while a debug session uses it. All
/// Samples requests of the source in one generation share this state, also those issued
/// before a hold began.
///
/// Its lock is the innermost one: no other lock is taken while it is held.
#[derive(Debug, Clone, Default)]
struct SourceHold(Arc<Mutex<HoldState>>);

#[derive(Debug, Default)]
struct HoldState {
    /// The hold in progress. Its mark is shared with the requests issued during it.
    active: Option<Arc<AtomicBool>>,
    /// The end of the last hold. A save detected before it can be admitted after it.
    ended_at: Option<Instant>,
}

impl SourceHold {
    fn lock(&self) -> std::sync::MutexGuard<'_, HoldState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn begin(&self) -> Option<RunHoldGuard> {
        let mut state = self.lock();
        if state.active.is_some() {
            return None;
        }
        state.active = Some(Arc::default());
        drop(state);
        Some(RunHoldGuard(Some(self.clone())))
    }

    fn end(&self, abandon: bool) {
        let mut state = self.lock();
        if let Some(mark) = state.active.take() {
            // Under the lock, so whoever sees the hold ended also sees the mark.
            mark.store(abandon, Ordering::Release);
        }
        state.ended_at = Some(Instant::now());
    }
}

/// Keeps the normal tests of one source from starting. `release` lets the latest one start.
/// Dropping the guard instead ends the hold too, but discards the requests issued during it,
/// so an owner that ends abnormally leaves neither a hold nor an old run behind.
///
/// Section 5 of INVARIANTS.md ("通常テストの開始の待機") lists what its owner has to keep.
#[must_use = "dropping the guard ends the hold and discards the requests issued during it"]
#[derive(Debug)]
pub(crate) struct RunHoldGuard(Option<SourceHold>);

impl RunHoldGuard {
    pub(crate) fn release(mut self) {
        if let Some(hold) = self.0.take() {
            hold.end(false);
        }
    }
}

impl Drop for RunHoldGuard {
    fn drop(&mut self) {
        if let Some(hold) = self.0.take() {
            hold.end(true);
        }
    }
}

/// Holds back the normal tests of the source that is debugged, in whatever generation its
/// contest has. A Refresh and Workspace Home end a generation while a session is still being
/// ended, and the next generation can accept a save before anyone looks at it, so a new
/// generation is held from its registration on.
///
/// Every run worker of a Workspace runtime tells it which generations accept runs, under the
/// control lock of the worker. Only the owner of the debug session begins and ends holds.
/// Locks are taken in this order: control of the worker, this, holds of a generation, hold.
#[derive(Debug, Clone, Default)]
pub(crate) struct DebugHolds(Arc<Mutex<DebugHoldState>>);

#[derive(Debug, Default)]
struct DebugHoldState {
    generations: HashMap<RunScope, RunGeneration>,
    held: Option<HeldSource>,
}

#[derive(Debug)]
struct HeldSource {
    contest_id: Arc<str>,
    task_id: Arc<str>,
    source: SourceName,
    /// One of each generation since the hold began. Those of ended generations are kept too,
    /// so that nothing ends before the release.
    guards: Vec<RunHoldGuard>,
}

impl HeldSource {
    fn new(target: &RunTarget, source: &SourceName) -> Self {
        Self {
            contest_id: target.scope.contest_id.clone(),
            task_id: target.task_id.clone(),
            source: source.clone(),
            guards: Vec::new(),
        }
    }

    fn is(&self, target: &RunTarget, source: &SourceName) -> bool {
        self.contest_id == target.scope.contest_id
            && self.task_id == target.task_id
            && self.source.file_name() == source.file_name()
    }

    fn hold_in(&mut self, generation: &RunGeneration) {
        let target = generation.scope().target(&self.task_id);
        self.guards
            .extend(generation.hold_samples(&target, &self.source));
    }

    fn release(self) {
        self.guards.into_iter().for_each(RunHoldGuard::release);
    }
}

// Without a debugger nothing begins a hold.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
impl DebugHolds {
    fn lock(&self) -> std::sync::MutexGuard<'_, DebugHoldState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Called before anyone can issue a request in `generation`.
    pub(crate) fn registered(&self, generation: &RunGeneration) {
        let mut state = self.lock();
        if let Some(held) = &mut state.held
            && *held.contest_id == *generation.scope().contest_id
        {
            held.hold_in(generation);
        }
        state
            .generations
            .insert(generation.scope().clone(), generation.clone());
    }

    /// `scope` accepts no more runs. A hold of it stays until the release.
    pub(crate) fn retired(&self, scope: &RunScope) {
        self.lock().generations.remove(scope);
    }

    pub(crate) fn is_registered(&self, scope: &RunScope) -> bool {
        self.lock().generations.contains_key(scope)
    }

    /// Holds `source`, and then releases what was held before. The same source just stays
    /// held. Changes nothing and returns `false` if the generation of `target` has ended.
    #[must_use]
    pub(crate) fn hold_only(&self, target: &RunTarget, source: &SourceName) -> bool {
        let mut state = self.lock();
        let DebugHoldState { generations, held } = &mut *state;
        let Some(generation) = generations.get(&target.scope) else {
            return false;
        };
        if !held.as_ref().is_some_and(|held| held.is(target, source)) {
            let mut next = HeldSource::new(target, source);
            next.hold_in(generation);
            if let Some(previous) = held.replace(next) {
                previous.release();
            }
        }
        true
    }

    /// Lets the latest held test of every generation start. An exit that ends a generation has
    /// to end it before this is called ("待機の所有者の条件" in INVARIANTS.md, section 5).
    pub(crate) fn release(&self) {
        if let Some(held) = self.lock().held.take() {
            held.release();
        }
    }

    /// The contest ID, the task ID, and the source whose tests are held.
    pub(crate) fn held_source(&self) -> Option<(Arc<str>, Arc<str>, SourceName)> {
        (self.lock().held.as_ref()).map(|held| {
            (
                held.contest_id.clone(),
                held.task_id.clone(),
                held.source.clone(),
            )
        })
    }

    #[cfg(test)]
    pub(crate) fn held(&self) -> Option<(String, String)> {
        self.held_source()
            .map(|(contest_id, _, source)| (contest_id.to_string(), source.file_name().into()))
    }
}

/// The part of a Samples request in the holds of its source.
#[derive(Debug, Clone)]
pub(crate) struct RequestHold {
    source: SourceHold,
    /// The mark of the hold during which the request was issued. Holds before and after it
    /// have their own marks, so abandoning one never affects requests of another.
    issued_during: Option<Arc<AtomicBool>>,
}

impl PartialEq for GenerationToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for GenerationToken {}

impl Hash for GenerationToken {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RunScope {
    contest_id: Arc<str>,
    generation: GenerationToken,
}

impl RunScope {
    pub(crate) fn new(contest_id: &str) -> Self {
        Self {
            contest_id: Arc::from(contest_id),
            generation: GenerationToken(Arc::default()),
        }
    }

    pub(crate) fn contest_id(&self) -> &str {
        &self.contest_id
    }

    pub(crate) fn target(&self, task_id: &str) -> RunTarget {
        RunTarget {
            scope: self.clone(),
            task_id: Arc::from(task_id),
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        static SCOPE: std::sync::OnceLock<RunScope> = std::sync::OnceLock::new();
        SCOPE.get_or_init(|| Self::new("abc123")).clone()
    }
}

// Shared by the registered context and each display model built for it.
#[derive(Debug, Clone)]
pub(crate) struct RunGeneration {
    scope: RunScope,
    state: Arc<RunGenerationState>,
}

#[derive(Debug)]
struct RunGenerationState {
    next_run_id: AtomicU64,
    source_gates: Mutex<HashMap<String, UserInputRunStartGate>>,
    source_lifetimes: SourceRunLifetimes,
    /// Kept until the generation ends, because the end of the last hold still matters to
    /// saves that are admitted later. Bounded by the sources that were run.
    source_holds: Mutex<HashMap<(Arc<str>, String), SourceHold>>,
}

impl RunGeneration {
    pub(crate) fn new(contest_id: &str) -> Self {
        Self::with_scope(RunScope::new(contest_id))
    }

    pub(crate) fn scope(&self) -> &RunScope {
        &self.scope
    }

    #[cfg(test)]
    pub(crate) fn fixture(scope: RunScope) -> Self {
        Self::with_scope(scope)
    }

    fn with_scope(scope: RunScope) -> Self {
        Self {
            scope,
            state: Arc::new(RunGenerationState {
                next_run_id: AtomicU64::new(1),
                source_gates: Mutex::default(),
                source_lifetimes: Mutex::default(),
                source_holds: Mutex::default(),
            }),
        }
    }

    pub(crate) fn next_run_id(&self) -> RunId {
        self.state
            .next_run_id
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("run ID space exhausted")
    }

    pub(crate) fn request(
        &self,
        task_id: &str,
        source: SourceName,
        debug: bool,
        kind: RunKind,
    ) -> RunRequest {
        self.request_issued_at(task_id, source, debug, kind, Instant::now())
    }

    /// A Samples request with the time it counts from. For a save that is its detection, not
    /// the end of its admission, so what the user started in between is the later operation.
    pub(crate) fn samples_request(
        &self,
        task_id: &str,
        source: SourceName,
        debug: bool,
        issued_at: Instant,
    ) -> RunRequest {
        self.request_issued_at(task_id, source, debug, RunKind::Samples, issued_at)
    }

    fn request_issued_at(
        &self,
        task_id: &str,
        source: SourceName,
        debug: bool,
        kind: RunKind,
        issued_at: Instant,
    ) -> RunRequest {
        let target = self.scope.target(task_id);
        let hold = matches!(kind, RunKind::Samples).then(|| {
            let source = self.source_hold(&target, &source);
            let issued_during = source.lock().active.clone();
            RequestHold {
                source,
                issued_during,
            }
        });
        let mut lifetimes = self
            .state
            .source_lifetimes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = (target.task_id.clone(), source.file_name().to_owned());
        let lifetime = lifetimes
            .get(&key)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                // The map keeps only weak references. Drop unused keys when adding a new one.
                lifetimes.retain(|_, lifetime| lifetime.strong_count() != 0);
                let lifetime = Arc::new(Mutex::new(false));
                lifetimes.insert(key, Arc::downgrade(&lifetime));
                lifetime
            });
        RunRequest {
            run_id: self.next_run_id(),
            target,
            source,
            source_lifetime: SourceRunLifetime(lifetime),
            issued_at,
            hold,
            debug,
            kind,
        }
    }

    fn source_hold(&self, target: &RunTarget, source: &SourceName) -> SourceHold {
        self.state
            .source_holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry((target.task_id.clone(), source.file_name().to_owned()))
            .or_default()
            .clone()
    }

    /// Holds back the normal tests of `source` until the guard ends. Saves and `r` are still
    /// admitted meanwhile and replace each other, so only the latest one runs afterwards. A
    /// test that the worker already selected is not stopped. `None` if a hold is in progress.
    pub(crate) fn hold_samples(
        &self,
        target: &RunTarget,
        source: &SourceName,
    ) -> Option<RunHoldGuard> {
        debug_assert_eq!(self.scope(), &target.scope);
        self.source_hold(target, source).begin()
    }

    pub(crate) fn retire_source(&self, target: &RunTarget, source: &SourceName) -> bool {
        debug_assert_eq!(self.scope(), &target.scope);
        let mut lifetimes = self
            .state
            .source_lifetimes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lifetime) = lifetimes
            .remove(&(target.task_id.clone(), source.file_name().to_owned()))
            .and_then(|lifetime| lifetime.upgrade())
        {
            *lifetime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            return true;
        }
        false
    }

    pub(crate) fn source_gate(&self, task_id: &str) -> UserInputRunStartGate {
        self.state
            .source_gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(task_id.to_owned())
            .or_default()
            .clone()
    }
}

// The logical problem is (contest_id, task_id). The scope ties its queued work,
// source revisions and events to a particular registered metadata generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RunTarget {
    pub(crate) scope: RunScope,
    pub(crate) task_id: Arc<str>,
}

#[cfg(test)]
impl RunTarget {
    pub(crate) fn fixture(problem: usize) -> Self {
        RunScope::fixture().target(&format!("abc123_{problem}"))
    }

    pub(crate) fn fixture_index(&self) -> usize {
        self.task_id
            .strip_prefix("abc123_")
            .unwrap()
            .parse()
            .unwrap()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunKind {
    Samples,
    UserInput(Arc<UserInputRunSnapshot>),
    Stress {
        base_seed: u64,
        count: Option<NonZeroU64>,
    },
}

impl RunKind {
    pub(crate) fn preserve_on_preemption(&self) -> bool {
        matches!(self, Self::Samples)
    }
}

#[derive(Debug, Clone)]
pub struct RunRequest {
    pub run_id: RunId,
    pub target: RunTarget,
    /// The exact source file this request runs, fixed when the request is issued. The
    /// language comes from it. The executor reads the name again under the registered
    /// metadata before running and never substitutes another source of the problem, also
    /// when the scheduler requeues the request.
    pub(crate) source: SourceName,
    pub(crate) source_lifetime: SourceRunLifetime,
    /// When the user asked for this run: the detection of the save, or the issue of any
    /// other request.
    pub(crate) issued_at: Instant,
    /// Only Samples requests take part in holds.
    pub(crate) hold: Option<RequestHold>,
    pub debug: bool,
    pub kind: RunKind,
}

// The time and the hold only decide when a request starts. They are not part of its identity.
impl PartialEq for RunRequest {
    fn eq(&self, other: &Self) -> bool {
        self.run_id == other.run_id
            && self.target == other.target
            && self.source == other.source
            && self.source_lifetime == other.source_lifetime
            && self.debug == other.debug
            && self.kind == other.kind
    }
}

impl Eq for RunRequest {}

impl RunRequest {
    pub(crate) fn matches(&self, target: &RunTarget, run_id: RunId) -> bool {
        self.target == *target && self.run_id == run_id
    }

    pub(crate) fn language(&self) -> Language {
        self.source.language()
    }

    /// A hold of the source keeps this request from starting now.
    pub(crate) fn is_held(&self) -> bool {
        self.hold
            .as_ref()
            .is_some_and(|hold| hold.source.lock().active.is_some())
    }

    /// The source is held now, or this was asked for before its last hold ended. Such a
    /// request must not stop what the user started on another problem after asking for it.
    pub(crate) fn concerns_hold(&self) -> bool {
        self.hold.as_ref().is_some_and(|hold| {
            let state = hold.source.lock();
            state.active.is_some() || state.ended_at.is_some_and(|ended| self.issued_at <= ended)
        })
    }

    /// The hold during which this was issued ended without a release.
    pub(crate) fn hold_abandoned(&self) -> bool {
        self.hold
            .as_ref()
            .and_then(|hold| hold.issued_during.as_ref())
            .is_some_and(|mark| mark.load(Ordering::Acquire))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunWorkerCommand {
    Run(RunRequest),
    CancelStress {
        target: RunTarget,
        run_id: RunId,
    },
    /// The sender already retired this source's requests and results. Drop its waiting
    /// requests and cancel its active Stress. Also retire User Input before the given revision.
    SourceRemoved {
        target: RunTarget,
        source: SourceName,
        retired_before: Option<u64>,
    },
    WorkspaceSave {
        permit: WorkspaceSavePermit,
        command: Box<RunWorkerCommand>,
    },
}

impl RunWorkerCommand {
    pub(crate) fn target(&self) -> &RunTarget {
        match self {
            Self::Run(request) => &request.target,
            Self::CancelStress { target, .. } | Self::SourceRemoved { target, .. } => target,
            Self::WorkspaceSave { command, .. } => command.target(),
        }
    }
}

/// A Workspace save's credit in the common run channel. Dropping a queued command,
/// including on disconnect, returns its credit even when it was never processed.
#[derive(Debug, Clone)]
pub struct WorkspaceSavePermit(Arc<WorkspaceSaveCredit>);

#[derive(Debug)]
struct WorkspaceSaveCredit(Arc<AtomicUsize>);

impl WorkspaceSavePermit {
    pub(crate) fn try_reserve(queued: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        queued
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < limit).then_some(count + 1)
            })
            .ok()?;
        Some(Self(Arc::new(WorkspaceSaveCredit(queued.clone()))))
    }
}

impl PartialEq for WorkspaceSavePermit {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for WorkspaceSavePermit {}

impl Drop for WorkspaceSaveCredit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub(crate) use super::run_results::RunResults;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserInputRunTarget {
    Persisted(u64),
    Draft(u64),
}

// Shared only by requests for one task in one execution generation. Removal and physical
// attempt admission use the same lock, including when the worker command is still queued.
// The current source is a concrete file (`SourceName`), so removing another source of the
// same problem and language never retires the current one.
#[derive(Debug, Clone, Default)]
pub struct UserInputRunStartGate(Arc<Mutex<SourceRevisions>>);

#[derive(Debug, Default)]
struct SourceRevisions {
    current: u64,
    retired_before: u64,
    source: Option<SourceName>,
}

impl UserInputRunStartGate {
    pub(crate) fn is_current(&self, revision: u64, source: &SourceName) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allows(revision, source)
    }

    pub(super) fn display_source(&self, source: &SourceName) -> u64 {
        let mut revisions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        revisions.source = Some(source.clone());
        revisions.current
    }

    /// The source that was used last, whether a view shows it or not.
    pub(super) fn source(&self) -> Option<SourceName> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .source
            .clone()
    }

    pub(super) fn current(&self) -> u64 {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
    }

    pub(crate) fn select_source(&self, source: &SourceName) -> u64 {
        let mut revisions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        revisions.source = Some(source.clone());
        revisions.advance()
    }

    /// Retires the requests of `source` if it is the current source. Removing any other
    /// source, including one of the same language, changes nothing.
    pub(crate) fn remove_source(&self, source: &SourceName) -> Option<u64> {
        let mut revisions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if revisions.source.as_ref() != Some(source) {
            return None;
        }
        revisions.source = None;
        let revision = revisions.advance();
        revisions.retired_before = revision;
        Some(revision)
    }

    /// A gate whose current source is `source` at `source_revision`, as the TUI leaves it
    /// when it issues a User Input request.
    #[cfg(test)]
    pub(crate) fn fixture(source_revision: u64, source: &SourceName) -> Self {
        let gate = Self::default();
        {
            let mut revisions = gate
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            revisions.current = source_revision;
            revisions.source = Some(source.clone());
        }
        gate
    }

    #[cfg(test)]
    pub(crate) fn retire_before(&self, source_revision: u64) {
        let mut revisions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        revisions.retired_before = revisions.retired_before.max(source_revision);
        revisions.current = revisions.current.max(source_revision);
    }

    pub(crate) fn is_retired(&self, source_revision: u64) -> bool {
        source_revision
            < self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retired_before
    }

    /// Runs `start` (the physical spawn) only for a request of the current source at the
    /// current revision, and not retired by a removal. A request of an earlier selection, of
    /// another source shown at the same revision (`display_source`), or of an earlier save of
    /// the same source never starts. Attempts already started are not affected.
    pub(crate) fn start_if_current<T>(
        &self,
        source_revision: u64,
        source: &SourceName,
        start: impl FnOnce() -> T,
    ) -> Option<T> {
        let revisions = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !revisions.allows(source_revision, source) {
            return None;
        }
        // Keep the guard until spawning has finished; a check followed by an unlocked spawn
        // would allow removal to win in between and still start the obsolete request.
        let started = start();
        drop(revisions);
        Some(started)
    }
}

impl SourceRevisions {
    fn allows(&self, revision: u64, source: &SourceName) -> bool {
        revision >= self.retired_before
            && revision == self.current
            && self.source.as_ref() == Some(source)
    }

    fn advance(&mut self) -> u64 {
        self.current = self
            .current
            .checked_add(1)
            .expect("source revision space exhausted");
        self.current
    }
}

#[derive(Debug, Clone)]
pub struct UserInputRunSnapshot {
    pub problem_index: String,
    pub target: UserInputRunTarget,
    // Exact stdin from Run or Save; source execution uses the normal live path.
    pub input: Arc<str>,
    // Reject completions after a source-change notification, without capturing source bytes.
    pub source_revision: u64,
    pub start_gate: UserInputRunStartGate,
}

// Admission control is mutable runtime state, not part of the immutable result identity.
impl PartialEq for UserInputRunSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.problem_index == other.problem_index
            && self.target == other.target
            && self.input == other.input
            && self.source_revision == other.source_revision
    }
}

impl Eq for UserInputRunSnapshot {}

#[cfg(test)]
mod user_input_start_gate_tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::mpsc;

    fn name(file: &str) -> SourceName {
        SourceName::fixture(&["D"], file)
    }

    /// Whether `start_if_current` called its spawn closure for this request.
    fn spawned(gate: &UserInputRunStartGate, revision: u64, source: &SourceName) -> bool {
        let called = Cell::new(false);
        let started = gate.start_if_current(revision, source, || called.set(true));
        assert_eq!(started.is_some(), called.get());
        called.get()
    }

    #[test]
    fn removal_and_physical_spawn_share_one_admission_boundary() {
        let gate = UserInputRunStartGate::default();
        let source = name("D.cpp");
        let revision = gate.select_source(&source);
        let worker_gate = gate.clone();
        let worker_source = source.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            worker_gate.start_if_current(revision, &worker_source, || {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                "started"
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // The source removal lock cannot be acquired while physical spawn is in progress.
        let locked_through_spawn = gate.0.try_lock().is_err();
        release_tx.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), Some("started"));
        assert!(locked_through_spawn);
        gate.retire_before(revision + 1);
        gate.retire_before(revision); // Delayed removal cannot lower the boundary.
        assert!(
            gate.start_if_current(revision, &source, || panic!("retired request spawned"))
                .is_none()
        );
        let recreated = gate.select_source(&source);
        assert_eq!(
            gate.start_if_current(recreated, &source, || "recreated"),
            Some("recreated")
        );
    }

    #[test]
    fn the_gate_identifies_the_current_source_by_file_and_not_by_language() {
        let gate = UserInputRunStartGate::default();
        let primary = gate.select_source(&name("D.cpp"));
        let current = gate.select_source(&name("D.2.cpp"));
        assert!(current > primary);
        // A request of the earlier source is superseded by revision, as before.
        assert!(!gate.is_retired(primary));
        // Removing other sources of the problem, including one of the same language,
        // neither retires the current source nor its requests.
        for other in ["D.cpp", "D.retry.cpp", "D.2.py"] {
            assert_eq!(gate.remove_source(&name(other)), None, "{other}");
        }
        assert!(!gate.is_retired(current));
        assert!(spawned(&gate, current, &name("D.2.cpp")));
        // Removing the current source retires everything up to the removal.
        let removed = gate.remove_source(&name("D.2.cpp")).unwrap();
        assert!(removed > current);
        assert!(gate.is_retired(current));
        assert!(!spawned(&gate, current, &name("D.2.cpp")));
        // The current source is gone: a later removal of it is not a second removal.
        assert_eq!(gate.remove_source(&name("D.2.cpp")), None);
        // Saving another source starts a new current source.
        let next = gate.select_source(&name("D.retry.cpp"));
        assert!(next > removed);
        assert!(spawned(&gate, next, &name("D.retry.cpp")));
    }

    #[test]
    fn a_request_starts_only_for_the_current_source_at_the_current_revision() {
        // Switching to another source of the same language.
        let gate = UserInputRunStartGate::default();
        let old = gate.select_source(&name("D.2.cpp"));
        let switched = gate.select_source(&name("D.cpp"));
        assert!(!spawned(&gate, old, &name("D.2.cpp")));
        assert!(spawned(&gate, switched, &name("D.cpp")));

        // Switching to another language.
        let gate = UserInputRunStartGate::default();
        let old = gate.select_source(&name("D.cpp"));
        let switched = gate.select_source(&name("D.py"));
        assert!(!spawned(&gate, old, &name("D.cpp")));
        assert!(spawned(&gate, switched, &name("D.py")));

        // A new revision of the same source (saved again).
        let gate = UserInputRunStartGate::default();
        let old = gate.select_source(&name("D.2.cpp"));
        let saved = gate.select_source(&name("D.2.cpp"));
        assert!(!spawned(&gate, old, &name("D.2.cpp")));
        assert!(spawned(&gate, saved, &name("D.2.cpp")));

        // Back to the original source: the old request is still of an old revision.
        let gate = UserInputRunStartGate::default();
        let old = gate.select_source(&name("D.2.cpp"));
        gate.select_source(&name("D.cpp"));
        let back = gate.select_source(&name("D.2.cpp"));
        assert!(!spawned(&gate, old, &name("D.2.cpp")));
        assert!(spawned(&gate, back, &name("D.2.cpp")));

        // Another source shown at the same revision (an automatic display).
        let gate = UserInputRunStartGate::default();
        let revision = gate.select_source(&name("D.2.cpp"));
        assert_eq!(gate.display_source(&name("D.cpp")), revision);
        assert!(!spawned(&gate, revision, &name("D.2.cpp")));
        assert!(spawned(&gate, revision, &name("D.cpp")));

        // A request naming another file than its revision's source never starts.
        let gate = UserInputRunStartGate::default();
        let revision = gate.select_source(&name("D.cpp"));
        assert!(!spawned(&gate, revision, &name("D.py")));
        assert!(!spawned(&gate, revision + 1, &name("D.cpp")));
    }

    #[test]
    fn removals_retire_only_the_current_source() {
        // The current source is removed: its request never starts, also after a reselect.
        let gate = UserInputRunStartGate::default();
        let current = gate.select_source(&name("D.cpp"));
        gate.remove_source(&name("D.cpp")).unwrap();
        assert!(!spawned(&gate, current, &name("D.cpp")));
        let recreated = gate.select_source(&name("D.cpp"));
        assert!(!spawned(&gate, current, &name("D.cpp")));
        assert!(spawned(&gate, recreated, &name("D.cpp")));

        // Another source is removed: the current request still starts.
        let gate = UserInputRunStartGate::default();
        let current = gate.select_source(&name("D.cpp"));
        assert_eq!(gate.remove_source(&name("D.2.cpp")), None);
        assert!(spawned(&gate, current, &name("D.cpp")));
    }

    #[test]
    fn a_selection_change_waits_for_a_spawn_in_progress_and_then_wins() {
        let gate = UserInputRunStartGate::default();
        let old = gate.select_source(&name("D.2.cpp"));
        let worker_gate = gate.clone();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            worker_gate.start_if_current(old, &name("D.2.cpp"), || {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                "started"
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let selecting_gate = gate.clone();
        let (selected_tx, selected_rx) = mpsc::channel();
        let selector = std::thread::spawn(move || {
            let revision = selecting_gate.select_source(&name("D.cpp"));
            selected_tx.send(revision).unwrap();
            revision
        });
        // The selection change cannot slip in between the check and the spawn.
        assert!(
            selected_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err()
        );
        release_tx.send(()).unwrap();
        // The spawn that began first completes; it is an attempt, not a request.
        assert_eq!(worker.join().unwrap(), Some("started"));
        let switched = selector.join().unwrap();
        // A second start of the old request after the change does not happen.
        assert!(!spawned(&gate, old, &name("D.2.cpp")));
        assert!(spawned(&gate, switched, &name("D.cpp")));
    }
}

#[cfg(test)]
mod source_hold_tests {
    use super::*;

    #[test]
    fn requests_concern_a_hold_until_one_is_detected_after_its_end() {
        let generation = RunGeneration::fixture(RunScope::fixture());
        let source = SourceName::primary_fixture("A", Language::Cpp);
        let target = RunTarget::fixture(0);
        let samples = |detected_at| {
            generation.samples_request(&target.task_id, source.clone(), false, detected_at)
        };
        let before = Instant::now();
        assert!(!samples(before).concerns_hold(), "never held");

        // Released without a request. Only saves detected until then still concern it.
        generation.hold_samples(&target, &source).unwrap().release();
        let late = samples(before);
        assert!(late.concerns_hold() && !late.is_held() && !late.hold_abandoned());
        let next = samples(Instant::now() + Duration::from_millis(1));
        assert!(!next.concerns_hold());

        // The end of an abandoned hold counts as well, and marks only its own requests.
        let hold = generation.hold_samples(&target, &source).unwrap();
        let during = samples(Instant::now());
        assert!(next.is_held() && during.is_held());
        drop(hold);
        assert!(during.concerns_hold() && during.hold_abandoned() && !during.is_held());
        assert!(!next.hold_abandoned() && !late.hold_abandoned());

        let other = SourceName::fixture(&["A"], "A.2.cpp");
        let _hold = generation.hold_samples(&target, &source).unwrap();
        let alternate = generation.samples_request(&target.task_id, other, false, Instant::now());
        assert!(!alternate.is_held() && !alternate.concerns_hold());
        let stress = generation.request(
            &target.task_id,
            source.clone(),
            false,
            RunKind::Stress {
                base_seed: 1,
                count: None,
            },
        );
        assert!(!stress.is_held() && !stress.concerns_hold());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInputRunStatus {
    Queued,
    Compiling,
    Running,
    Finished,
    RuntimeError,
    TimedOut,
    CompileError,
    CompileTimedOut,
    Cancelled,
    Failed,
}

impl UserInputRunStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Compiling | Self::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Compiling => "Compiling",
            Self::Running => "Running",
            Self::Finished => "Finished",
            Self::RuntimeError => "Runtime Error",
            Self::TimedOut => "Time Limit Exceeded",
            Self::CompileError => "Compile Error",
            Self::CompileTimedOut => "Compile Timed Out",
            Self::Cancelled => "Cancelled",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputRunResult {
    pub status: UserInputRunStatus,
    pub stdout: String,
    pub stderr: String,
    pub elapsed: Duration,
}

#[derive(Debug)]
pub enum UserInputRunEvent {
    Running,
    Finished(UserInputRunResult),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestEvent {
    NoSamples,
    SavedStressCaseSkipped {
        reason: String,
    },

    CompileFailed {
        stderr: String,
    },

    CompileTimedOut {
        elapsed: Duration,
    },

    TestCaseLayout {
        sample_cases: usize,
        stress_case: Option<Sample>,
    },

    TestRunStarted {
        total_cases: usize,
    },

    TestCaseAccepted {
        number: usize,
        elapsed: Duration,
    },
    TestCaseWrongAnswer {
        number: usize,
        elapsed: Duration,
    },

    TestCaseComparison {
        number: usize,
        input: String,
        expected: String,
        actual: String,
    },

    TestCaseRuntimeError {
        number: usize,
        elapsed: Duration,
    },

    TestCaseTimedOut {
        number: usize,
        elapsed: Duration,
    },

    TestCaseStderr {
        number: usize,
        stderr: String,
    },

    TestRunFinished {
        accepted: usize,
        total_cases: usize,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum StressEvent {
    Started {
        base_seed: u64,
        case_limit: Option<u64>,
    },
    Progress {
        case_number: u64,
        seed: u64,
        passed: u64,
        elapsed: Duration,
        cases_per_second: f64,
    },
    Failed {
        kind: CandidateFailureKind,
        case_number: u64,
        base_seed: u64,
        seed: u64,
        input: String,
        expected: String,
        actual: String,
        stderr: String,
        candidate_elapsed: Duration,
        elapsed: Duration,
        saved_to: PathBuf,
    },
    Finished {
        cases: u64,
        elapsed: Duration,
    },
    Cancelled {
        cases: u64,
        elapsed: Duration,
    },
}

#[derive(Debug)]
pub enum Message {
    ExecutionChanged,
    RunRejected {
        target: RunTarget,
        run_id: RunId,
        error: Option<String>,
    },
    WorkspaceSource {
        target: RunTarget,
        revision: u64,
        path: PathBuf,
        name: SourceName,
    },
    WorkspaceSourceRemoved {
        target: RunTarget,
        revision: u64,
        name: SourceName,
    },
    WorkspaceWatchWarning(Option<String>),
    WorkspaceWatchInvalidated,
    UserInputRunEvent {
        run_id: RunId,
        target: RunTarget,
        snapshot: Arc<UserInputRunSnapshot>,
        event: UserInputRunEvent,
    },
    /// A save of `name`, a regular file at `path` directly in the Contest directory, first
    /// noticed at `detected_at`.
    SourceChanged {
        problem: usize,
        path: PathBuf,
        name: SourceName,
        detected_at: Instant,
    },
    /// `path` is gone or no longer a runnable source.
    SourceRemoved {
        problem: usize,
        path: PathBuf,
        name: SourceName,
    },

    WatcherFailed(io::Error),

    WorkerFailed(io::Error),

    RunStarted {
        run_id: RunId,
        target: RunTarget,
    },

    // The sender must emit this only after the old physical attempt has stopped sending events
    // and its thread has been joined. The same logical run_id is then safe to start again.
    RunRequeued {
        run_id: RunId,
        target: RunTarget,
    },

    CompileDiagnostics {
        run_id: RunId,
        target: RunTarget,
        stderr: String,
    },

    RunEvent {
        run_id: RunId,
        target: RunTarget,
        event: TestEvent,
    },

    StressEvent {
        run_id: RunId,
        target: RunTarget,
        event: StressEvent,
    },

    RunCancelled {
        run_id: RunId,
        target: RunTarget,
    },

    RunCompleted {
        run_id: RunId,
        target: RunTarget,
    },

    RunFailed {
        run_id: RunId,
        target: RunTarget,
        error: String,
    },
}
