//! The interactive debugging of one Workspace runtime.
//!
//! [`DebugHub`] knows what is debugged now, what starts next, how the last session ended, and what
//! may be left of earlier ones. Like the submissions it belongs to the Workspace runtime and not to
//! a view: it goes on while other problems or contests are shown, and in Workspace Home. It knows
//! neither the screen nor the keys.
//!
//! All of it happens in [`DebugHub::poll`], which never waits and touches no file. What the user or
//! a save asks for in between only changes what the next `poll` does, so that whatever ends a
//! generation of runs in the same turn comes before a start, and before a hold of the normal tests
//! is released (section 5 of INVARIANTS.md, "待機の所有者の条件").
//!
//! ```text
//!         start            end asked for           completed
//! nothing ─────▶ running ───────────────▶ ending ───────────▶ nothing, maybe with a result
//!                   ▲                       │ with a next target
//!                   └───────────────────────┴──▶ waits for a comparison of its source, if any
//! ```
//!
//! What the user certainly stopped in the editor is ending as well, though nobody asked for the end:
//! it leaves no result, and the view need not wait for what is left of it. Whatever needs the end
//! then (a next target, a view that is left, the end of atc) asks for it, because the user can still
//! restart the program in the editor. If they do that before anything asked, it is running again.
//!
//! A session can also end by itself. While what is left of it is looked at then, it still counts as
//! running, because its result may stay; only a request for the same target is one for the next
//! session already.
//!
//! Whether to go on after a save is decided by the content of the source alone, never by the time
//! or the order of the notices: a notice of a save from before the start can come after it.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::message::{DebugHolds, RunScope, RunTarget};
use crate::debugger::{
    self, Completion, DebugCase, EndKind, Event, ExecutionGeneration, OutputChunk, PrepareStep,
    Reclaim, SessionHandle, SessionSnapshot, SourceContent, StartRequest, Stream,
};
use crate::source_name::SourceName;

#[cfg(test)]
pub(crate) mod stand_in;
#[cfg(test)]
mod tests;
// So that the hub of the systems without a debugger is compiled here as well.
#[cfg(test)]
#[path = "debug_hub/unavailable.rs"]
mod unavailable;

/// How many events one [`DebugHub::poll`] takes, so that a program that never stops writing leaves
/// time for the input and the screen.
const EVENTS_PER_POLL: usize = 32;

/// Two reads of a source with at least this much between them have to agree. That passes over a
/// save that is half written, and a file that is gone only while it is replaced.
const SETTLE_GAP: Duration = Duration::from_millis(100);

/// When a source that does not settle counts as unreadable, from the first request to look at it.
const SETTLE_LIMIT: Duration = Duration::from_secs(5);

/// What the hub needs of the debugger. Tests have their own.
pub(crate) trait DebugService {
    /// Returns at once. Fails only when nothing was started.
    fn start(&self, request: StartRequest) -> io::Result<Box<dyn DebugSession>>;

    /// Returns at once. The answer comes once; a channel that is disconnected without it means that
    /// the source cannot be read.
    fn read_source(&self, source: PathBuf) -> Receiver<SourceContent>;
}

/// A session, from its start until it is dropped. It is dropped only after [`Event::Completed`],
/// because a drop waits for the end.
pub(crate) trait DebugSession {
    /// The next event, without waiting.
    fn next_event(&self) -> Option<Event>;
    fn case(&self) -> Option<Arc<DebugCase>>;
    /// A copy of at most `max` bytes of what a run wrote, from `offset`. `None` if it is not kept.
    fn output(
        &self,
        generation: ExecutionGeneration,
        stream: Stream,
        offset: usize,
        max: usize,
    ) -> Option<OutputChunk>;
    fn end(&self);
    fn force(&self);
}

struct Debugger;

impl DebugService for Debugger {
    fn start(&self, request: StartRequest) -> io::Result<Box<dyn DebugSession>> {
        // The loops look at the hub in every turn, so nothing has to wake them.
        debugger::start(request, None).map(|session| Box::new(session) as _)
    }

    fn read_source(&self, source: PathBuf) -> Receiver<SourceContent> {
        debugger::read_source(source)
    }
}

impl DebugSession for SessionHandle {
    fn next_event(&self) -> Option<Event> {
        SessionHandle::next_event(self, Duration::ZERO)
    }

    fn case(&self) -> Option<Arc<DebugCase>> {
        SessionHandle::case(self)
    }

    fn output(
        &self,
        generation: ExecutionGeneration,
        stream: Stream,
        offset: usize,
        max: usize,
    ) -> Option<OutputChunk> {
        SessionHandle::output(self, generation, stream, offset, max)
    }

    fn end(&self) {
        self.end_handle().end();
    }

    fn force(&self) {
        self.end_handle().force();
    }
}

/// What to debug, fixed when it was asked for.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    run: RunTarget,
    request: StartRequest,
}

impl Target {
    /// `run` is the problem of `request` in the generation that the view shows.
    pub(crate) fn new(run: RunTarget, request: StartRequest) -> Self {
        debug_assert_eq!(run.scope.contest_id(), request.target.contest_id);
        debug_assert_eq!(*run.task_id, *request.target.problem.task_id);
        Self { run, request }
    }

    pub(crate) fn contest_id(&self) -> &str {
        self.run.scope.contest_id()
    }

    pub(crate) fn task_id(&self) -> &str {
        &self.run.task_id
    }

    pub(crate) fn source(&self) -> &SourceName {
        &self.request.target.source
    }

    pub(crate) fn sample(&self) -> NonZeroUsize {
        self.request.sample
    }

    fn path(&self) -> PathBuf {
        self.request
            .target
            .contest_directory
            .join(self.source().file_name())
    }

    fn is(&self, other: &Self) -> bool {
        self.run == other.run
            && self.source().file_name() == other.source().file_name()
            && self.sample() == other.sample()
    }

    fn is_source(&self, contest_id: &str, task_id: &str, source: &SourceName) -> bool {
        self.contest_id() == contest_id
            && self.task_id() == task_id
            && self.source().file_name() == source.file_name()
    }
}

/// A target with what is known about its source. It stays together from the request to the result.
#[derive(Debug, Clone)]
struct Subject {
    target: Target,
    /// The SHA-256 of the source that a save is compared with: the first content that settled after
    /// the request, or what the program was built from if that was known earlier.
    baseline: Option<String>,
    /// The last look at the source after a save did not tell what is in it.
    unverified: bool,
}

impl Subject {
    fn new(target: Target, baseline: Option<String>) -> Self {
        Self {
            target,
            baseline,
            unverified: false,
        }
    }
}

/// One run of a debugged program. No other run of any session has the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunKey {
    session: u64,
    generation: ExecutionGeneration,
}

/// A session with what its events told that it does not keep itself. A result keeps it.
pub(crate) struct Followed {
    /// Counts the sessions of the hub.
    number: u64,
    session: Box<dyn DebugSession>,
    notes: Vec<Arc<str>>,
    /// The last run that was let start, which may still wait for the debugger.
    launched: Option<ExecutionGeneration>,
}

impl Followed {
    /// The input and the expected output, once they are fixed.
    pub(crate) fn case(&self) -> Option<Arc<DebugCase>> {
        self.session.case()
    }

    /// What the preparation noticed.
    pub(crate) fn notes(&self) -> &[Arc<str>] {
        &self.notes
    }

    pub(crate) fn run(&self) -> Option<RunKey> {
        self.launched.map(|generation| RunKey {
            session: self.number,
            generation,
        })
    }

    /// See [`DebugSession::output`]: that of [`Self::run`].
    pub(crate) fn output(&self, stream: Stream, offset: usize, max: usize) -> Option<OutputChunk> {
        self.session.output(self.launched?, stream, offset, max)
    }
}

struct Active {
    subject: Subject,
    followed: Followed,
    /// What the events that were taken tell.
    snapshot: SessionSnapshot,
    /// Once atc wants the end, or the user stopped it in the editor.
    ending: Option<Ending>,
    /// Its end is decided, whoever asked for it ([`Event::Reclaiming`]). [`Event::Completed`]
    /// follows, which can take a while.
    reclaiming: bool,
}

#[derive(Default)]
struct Ending {
    /// What to show when the session is over and nothing follows it: why a generation of runs that
    /// ended took a debug session with it. Any other end by atc leaves nothing.
    leaves: Option<DebugResult>,
    /// The session was asked to end. Not yet for what was only stopped in the editor.
    asked: bool,
    forced: bool,
}

/// How the last request to debug ended.
struct DebugResult {
    subject: Subject,
    outcome: Outcome,
}

enum Outcome {
    /// The session keeps the input, the expected output, and the output of its runs.
    Ended {
        followed: Followed,
        completion: Arc<Completion>,
    },
    /// The session could not even be started, with the reason.
    NotStarted(Arc<str>),
    GenerationEnded,
}

/// What a request without another target is about, for whoever shows it.
pub(crate) struct Current<'a> {
    pub(crate) target: &'a Target,
    /// The last look at its source after a save did not tell what is in it.
    pub(crate) unverified: bool,
    pub(crate) state: CurrentState<'a>,
    /// Its session, if there is or was one. That of an earlier target never comes with this one.
    pub(crate) followed: Option<&'a Followed>,
}

pub(crate) enum CurrentState<'a> {
    /// It starts when what is before it is over.
    Next,
    Running(&'a SessionSnapshot),
    Ended(&'a Arc<Completion>),
    /// Not even a session was started, for this reason.
    NotStarted(&'a Arc<str>),
    GenerationEnded,
}

/// Processes of an earlier session may still run.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReclaimWarning {
    directory: Option<PathBuf>,
    detail: String,
}

/// Why a source is looked at. A later one takes the place of an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    /// It is to be debugged: only the baseline is wanted.
    Request,
    /// It may have been saved or removed.
    Save,
    /// The same target was asked for again: if the source is another one, debug that.
    SameTarget,
}

/// The one look at a source that is in progress. It belongs to what [`DebugHub::compared`] returns.
struct Check {
    source: PathBuf,
    cause: Cause,
    deadline: Instant,
    /// The last answer, with the time it was seen.
    last: Option<(SourceContent, Instant)>,
}

struct Read {
    answer: Receiver<SourceContent>,
    /// It began after everything that the check has to see.
    wanted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Same,
    Changed(String),
    Missing,
    Unknown,
}

/// Whether a comparison ends what it was made for: the debug session, the next target, or the
/// result that is shown. A normal test is due after every save in any case, and runs once nothing
/// holds it back.
///
/// This is the only place that knows it. To let a save without a change end the session as well,
/// the answer for `Same` is not enough: a notice of a save from before the start can come after it,
/// and must not end what was just started. The content does not tell the two apart.
fn ends_debugging(verdict: &Verdict) -> bool {
    match verdict {
        Verdict::Same | Verdict::Unknown => false,
        Verdict::Changed(_) | Verdict::Missing => true,
    }
}

/// The contest of the target was reloaded, closed, or moved away since the view was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GenerationEnded;

impl fmt::Display for GenerationEnded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the contest was closed or reloaded")
    }
}

pub(crate) struct DebugHub {
    service: Box<dyn DebugService>,
    /// Held for a source from its start until nothing of its session is left to wait for.
    holds: DebugHolds,
    session: Option<Active>,
    /// What starts when the session, which is ending then, is over.
    next: Option<Subject>,
    /// Only without a session and without a next target.
    result: Option<DebugResult>,
    warnings: Vec<ReclaimWarning>,
    check: Option<Check>,
    /// At most one for each source, also when a check is over: one that hangs keeps its thread.
    reads: HashMap<PathBuf, Read>,
    /// How many sessions were started.
    sessions: u64,
}

impl Default for DebugHub {
    fn default() -> Self {
        Self::with_service(Box::new(Debugger))
    }
}

impl DebugHub {
    pub(crate) fn with_service(service: Box<dyn DebugService>) -> Self {
        Self {
            service,
            holds: DebugHolds::default(),
            session: None,
            next: None,
            result: None,
            warnings: Vec::new(),
            check: None,
            reads: HashMap::new(),
            sessions: 0,
        }
    }

    /// For the run workers of the same runtime.
    pub(crate) fn holds(&self) -> DebugHolds {
        self.holds.clone()
    }

    /// Whether there is a session whose end has to be waited for before atc ends.
    pub(crate) fn is_active(&self) -> bool {
        self.session.is_some()
    }

    /// The present target: the next one, the one of the session while that is not ending, or the one
    /// of the result.
    pub(crate) fn target(&self) -> Option<&Target> {
        self.current().map(|current| current.target)
    }

    /// [`Self::target`] with what is known about it.
    pub(crate) fn current(&self) -> Option<Current<'_>> {
        let (subject, state, followed) = if let Some(next) = &self.next {
            (next, CurrentState::Next, None)
        } else if let Some(active) = self.running() {
            let state = CurrentState::Running(&active.snapshot);
            (&active.subject, state, Some(&active.followed))
        } else {
            let result = self.result.as_ref()?;
            let (state, followed) = match &result.outcome {
                Outcome::Ended {
                    followed,
                    completion,
                } => (CurrentState::Ended(completion), Some(followed)),
                Outcome::NotStarted(reason) => (CurrentState::NotStarted(reason), None),
                Outcome::GenerationEnded => (CurrentState::GenerationEnded, None),
            };
            (&result.subject, state, followed)
        };
        Some(Current {
            target: &subject.target,
            unverified: subject.unverified,
            state,
            followed,
        })
    }

    /// What is ending now, because of atc or of a Stop in the editor.
    pub(crate) fn ending(&self) -> Option<&Target> {
        self.session
            .as_ref()
            .filter(|active| active.ending.is_some())
            .map(|active| &active.subject.target)
    }

    /// Whether something of an earlier session may still run.
    pub(crate) fn has_warnings(&self) -> bool {
        !self.warnings.is_empty()
    }

    /// The directory with the files of each such session, if they were kept, and what is not
    /// confirmed about it.
    pub(crate) fn warnings(&self) -> impl Iterator<Item = (Option<&Path>, &str)> {
        (self.warnings.iter()).map(|it| (it.directory.as_deref(), it.detail.as_str()))
    }

    /// Debugs `target`, after the end of what is debugged now. While that is `target` itself, only a
    /// changed source starts it anew, unless its end is decided already. Of several requests the
    /// last one counts.
    pub(crate) fn start(&mut self, target: Target, now: Instant) -> Result<(), GenerationEnded> {
        if !self.holds.is_registered(&target.run.scope) {
            return Err(GenerationEnded);
        }
        if self
            .running()
            .is_some_and(|active| !active.reclaiming && active.subject.target.is(&target))
        {
            self.look(Cause::SameTarget, now);
        } else {
            self.start_anew(Subject::new(target, None), now);
        }
        Ok(())
    }

    /// Debugs `target` anew, whatever is in its source, also while it is debugged. It takes the place
    /// of everything before it.
    pub(crate) fn restart(&mut self, target: Target, now: Instant) -> Result<(), GenerationEnded> {
        if !self.holds.is_registered(&target.run.scope) {
            return Err(GenerationEnded);
        }
        self.start_anew(Subject::new(target, None), now);
        Ok(())
    }

    /// Ends what is debugged, and forgets the next target and the result. The warnings stay.
    pub(crate) fn dismiss(&mut self) {
        self.leave(|_| true);
    }

    /// `source` of a problem may have been saved or removed. Call it after the notices of one save
    /// were taken together: what is written after the call is seen only with the next one.
    // The Watch does not tell its saves yet (C2 of DBG4).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn source_changed(
        &mut self,
        contest_id: &str,
        task_id: &str,
        source: &SourceName,
        now: Instant,
    ) {
        if self
            .compared()
            .is_some_and(|subject| subject.target.is_source(contest_id, task_id, source))
        {
            self.look(Cause::Save, now);
        }
    }

    /// Every generation of runs is about to end: Workspace Home. Only asks for the end.
    pub(crate) fn leave_all(&mut self) {
        self.leave(|_| true);
    }

    /// The generation of `contest_id` is about to end: its Refresh, or a switch away from it that
    /// does not keep it. Only asks for the end.
    pub(crate) fn leave_contest(&mut self, contest_id: &str) {
        self.leave(|scope| scope.contest_id() == contest_id);
    }

    fn leave(&mut self, ends: impl Fn(&RunScope) -> bool) {
        let ends = |subject: &Subject| ends(&subject.target.run.scope);
        if self.next.as_ref().is_some_and(&ends) {
            self.next = None;
            self.drop_check();
        }
        if (self.session.as_ref()).is_some_and(|active| ends(&active.subject)) {
            self.end(None);
        }
        if let Some(ending) = self.session.as_mut().and_then(|it| it.ending.as_mut()) {
            ending.leaves.take_if(|result| ends(&result.subject));
        }
        if self.result.take_if(|it| ends(&it.subject)).is_some() {
            self.drop_check();
        }
    }

    /// atc ends. Call [`Self::poll`] until [`Self::is_active`] is false.
    pub(crate) fn request_exit(&mut self) {
        if self.next.take().is_some() {
            self.drop_check();
        }
        self.end(None);
    }

    /// Ends the session, which is ending already, without the editor. Asks once.
    pub(crate) fn force_end(&mut self) {
        if let Some(active) = &mut self.session
            && let Some(ending) = &mut active.ending
            && !ending.forced
        {
            ending.asked = true;
            ending.forced = true;
            active.followed.session.force();
        }
    }

    /// Takes the next steps. Call it after everything that can end a generation of runs in this
    /// turn was looked at, and not while input that was read is still waiting.
    pub(crate) fn poll(&mut self, now: Instant) {
        self.notice_ended_generations();
        // Before the comparison: what already happened to the session decides what a request means.
        for _ in 0..EVENTS_PER_POLL {
            let Some(event) =
                (self.session.as_ref()).and_then(|it| it.followed.session.next_event())
            else {
                break;
            };
            self.apply(event, now);
        }
        if let Some((cause, content)) = self.advance_check(now) {
            self.compare(cause, content, now);
        }
        self.begin_next();
        if !self.needs_hold() {
            self.holds.release();
        }
    }

    /// The session while it is not ending.
    fn running(&self) -> Option<&Active> {
        self.session
            .as_ref()
            .filter(|active| active.ending.is_none())
    }

    /// What a save of its source is compared with. An ending session is not: nothing depends on it.
    fn compared(&mut self) -> Option<&mut Subject> {
        if let Some(next) = &mut self.next {
            return Some(next);
        }
        match &mut self.session {
            Some(active) => active.ending.is_none().then_some(&mut active.subject),
            None => self.result.as_mut().map(|result| &mut result.subject),
        }
    }

    fn needs_hold(&self) -> bool {
        self.session.is_some()
            || self.next.is_some()
            // The session was over without `Event::Reclaiming`, as after a failed preparation, while a
            // second request for it was compared: a normal test must not run before the start that
            // this can lead to.
            || self
                .check
                .as_ref()
                .is_some_and(|check| check.cause == Cause::SameTarget)
    }

    /// Makes `subject` the next one to start, in the place of everything before it.
    fn start_anew(&mut self, subject: Subject, now: Instant) {
        self.end(None);
        self.drop_check();
        self.result = None;
        let known = subject.baseline.is_some();
        self.next = Some(subject);
        if !known {
            self.look(Cause::Request, now);
        }
    }

    /// Asks the session to end, if there is one, once. `leaves` is its result, unless it is ending
    /// already: then only the request may be missing, and what it leaves stays decided.
    fn end(&mut self, leaves: Option<DebugResult>) {
        if self.running().is_some() {
            self.drop_check();
        }
        if let Some(active) = &mut self.session {
            let ending = active.ending.get_or_insert_with(|| Ending {
                leaves,
                ..Ending::default()
            });
            if !std::mem::replace(&mut ending.asked, true) {
                active.followed.session.end();
            }
        }
    }

    /// Once the session is over, moves the hold to the next target, and starts that. A comparison
    /// with its baseline comes first; a read for the baseline alone goes on with the new session.
    fn begin_next(&mut self) {
        if self.session.is_some() {
            return;
        }
        let Some(next) = &self.next else {
            return;
        };
        let held = (self.holds).hold_only(&next.target.run, next.target.source());
        if held && next.baseline.is_some() && self.check.is_some() {
            return;
        }
        let Some(subject) = self.next.take() else {
            return;
        };
        if !held {
            self.drop_check();
            self.result = Some(DebugResult {
                subject,
                outcome: Outcome::GenerationEnded,
            });
            return;
        }
        match self.service.start(subject.target.request.clone()) {
            Ok(session) => {
                self.sessions += 1;
                self.session = Some(Active {
                    subject,
                    followed: Followed {
                        number: self.sessions,
                        session,
                        notes: Vec::new(),
                        launched: None,
                    },
                    snapshot: SessionSnapshot::default(),
                    ending: None,
                    reclaiming: false,
                });
            }
            Err(error) => {
                self.result = Some(DebugResult {
                    subject,
                    outcome: Outcome::NotStarted(error.to_string().into()),
                });
            }
        }
    }

    /// A generation can end without the view: the watcher found that its contest is no longer what
    /// it was, or its worker ended.
    fn notice_ended_generations(&mut self) {
        let ended = |subject: &Subject| !self.holds.is_registered(&subject.target.run.scope);
        let left = |subject: Subject| DebugResult {
            subject,
            outcome: Outcome::GenerationEnded,
        };
        if let Some(subject) = self.next.take_if(|next| ended(next)) {
            self.drop_check();
            match self.session.as_mut().and_then(|it| it.ending.as_mut()) {
                Some(ending) => ending.leaves = Some(left(subject)),
                None => self.result = Some(left(subject)),
            }
        } else if let Some(active) = self.running().filter(|active| ended(&active.subject)) {
            let subject = active.subject.clone();
            self.end(Some(left(subject)));
        } else if let Some(result) = self.result.take_if(|result| {
            ended(&result.subject) && !matches!(result.outcome, Outcome::GenerationEnded)
        }) {
            self.drop_check();
            self.result = Some(left(result.subject));
        }
        // Stopped in the editor: the user could still restart it there. For any other end this asks
        // for nothing.
        if self.session.as_ref().is_some_and(|active| {
            active.ending.is_some() && !self.holds.is_registered(&active.subject.target.run.scope)
        }) {
            self.end(None);
        }
    }

    fn apply(&mut self, event: Event, now: Instant) {
        if let Some(active) = &mut self.session {
            active.snapshot.apply(&event);
            match &event {
                Event::Note(note) => active.followed.notes.push(note.as_str().into()),
                Event::Launching { generation } => active.followed.launched = Some(*generation),
                _ => {}
            }
        }
        match event {
            // What was left of earlier sessions was settled right before. One that no later session
            // can find stays: nobody can tell that it is gone.
            Event::Preparing(PrepareStep::Building) => {
                self.warnings.retain(|warning| warning.directory.is_none());
            }
            Event::Published => self.compare_built(now),
            Event::StoppedInEditor => self.stopped_in_editor(now),
            Event::Launching { .. } => self.restarted_in_editor(),
            Event::Reclaiming { .. } => self.reclaiming(now),
            Event::Completed(completion) => self.completed(completion),
            _ => {}
        }
    }

    /// The end of the session is decided. If atc did not ask for it, the result is still open. But
    /// what was asked for again is not debugged any more, whatever its source has become.
    fn reclaiming(&mut self, now: Instant) {
        let again = self.asked_again();
        if let Some(active) = &mut self.session {
            active.reclaiming = true;
        }
        if let Some(target) = again {
            self.start_anew(Subject::new(target, None), now);
        }
    }

    /// The user stopped it in the editor. What is left of it goes on in the background: the end is
    /// not asked for, and [`Event::Completed`] decides as ever when the hold can be released.
    fn stopped_in_editor(&mut self, now: Instant) {
        let again = self.asked_again();
        if self.running().is_none() {
            return;
        }
        self.drop_check();
        if let Some(active) = &mut self.session {
            active.ending = Some(Ending::default());
        }
        if let Some(target) = again {
            self.start_anew(Subject::new(target, None), now);
        }
    }

    /// Another run was let start. The user restarted what they had stopped, unless atc wants its end
    /// by now.
    fn restarted_in_editor(&mut self) {
        if let Some(active) = &mut self.session {
            active.ending.take_if(|ending| !ending.asked);
        }
    }

    /// The target of the running session, while a second request for it is compared.
    fn asked_again(&self) -> Option<Target> {
        let check = self.check.as_ref()?;
        let active = self.running()?;
        (check.cause == Cause::SameTarget).then(|| active.subject.target.clone())
    }

    fn completed(&mut self, completion: Completion) {
        let Some(Active {
            subject,
            followed,
            ending,
            ..
        }) = self.session.take()
        else {
            return;
        };
        if let Reclaim::Unconfirmed { directory, detail } = &completion.reclaim {
            self.warnings.push(ReclaimWarning {
                directory: directory.clone(),
                detail: detail.clone(),
            });
        }
        let result = match ending {
            Some(ending) => ending.leaves,
            None => is_result(completion.kind).then_some(DebugResult {
                subject,
                outcome: Outcome::Ended {
                    followed,
                    completion: completion.into(),
                },
            }),
        };
        if self.next.is_none() {
            // A comparison goes on with the result. Without one there is nothing to compare with.
            if result.is_none() {
                self.drop_check();
            }
            self.result = result;
        }
    }

    /// The program was built. If that was from another content than the baseline, it is not what the
    /// user asked for, even when the source is the same again by now.
    fn compare_built(&mut self, now: Instant) {
        let Some(active) = self
            .session
            .as_mut()
            .filter(|active| active.ending.is_none())
        else {
            return;
        };
        let Some(case) = active.followed.case() else {
            return;
        };
        match &active.subject.baseline {
            None => {
                active.subject.baseline = Some(case.source_sha256.clone());
                // The read for the baseline is now a comparison with it.
                if let Some(check) = &mut self.check {
                    check.cause = check.cause.max(Cause::Save);
                }
            }
            Some(baseline) if *baseline != case.source_sha256 => match self.asked_again() {
                Some(target) => self.start_anew(Subject::new(target, None), now),
                None => self.end(None),
            },
            Some(_) => {}
        }
    }

    /// Looks at the source of [`Self::compared`]. A look in progress starts over, but does not get
    /// more time.
    fn look(&mut self, cause: Cause, now: Instant) {
        let Some(source) = self.compared().map(|subject| subject.target.path()) else {
            return;
        };
        let (cause, deadline) = match &self.check {
            Some(check) => (check.cause.max(cause), check.deadline),
            None => (cause, now + SETTLE_LIMIT),
        };
        self.drop_check();
        self.check = Some(Check {
            source,
            cause,
            deadline,
            last: None,
        });
        self.read_for_check(now);
    }

    fn drop_check(&mut self) {
        self.check = None;
        for read in self.reads.values_mut() {
            read.wanted = false;
        }
    }

    fn read_for_check(&mut self, now: Instant) {
        if let Some(check) = &self.check
            && !self.reads.contains_key(&check.source)
            && check
                .last
                .as_ref()
                .is_none_or(|(_, seen)| now.saturating_duration_since(*seen) >= SETTLE_GAP)
        {
            let answer = self.service.read_source(check.source.clone());
            let read = Read {
                answer,
                wanted: true,
            };
            self.reads.insert(check.source.clone(), read);
        }
    }

    /// Returns what is in the source once two reads agree, or the time is over.
    fn advance_check(&mut self, now: Instant) -> Option<(Cause, SourceContent)> {
        let mut found = None;
        self.reads.retain(|_, read| {
            let content = match read.answer.try_recv() {
                Ok(content) => content,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    SourceContent::Unreadable("the read ended without an answer".into())
                }
            };
            if read.wanted {
                found = Some(content);
            }
            false
        });
        let check = self.check.as_mut()?;
        let cause = check.cause;
        if let Some(content) = found {
            if check
                .last
                .as_ref()
                .is_some_and(|(last, _)| *last == content)
            {
                self.drop_check();
                return Some((cause, content));
            }
            check.last = Some((content, now));
        }
        if now >= check.deadline {
            self.drop_check();
            let reason = "the source did not settle in time".to_owned();
            return Some((cause, SourceContent::Unreadable(reason)));
        }
        self.read_for_check(now);
        None
    }

    /// The end of a check: `content` is what is in the source of [`Self::compared`].
    fn compare(&mut self, cause: Cause, content: SourceContent, now: Instant) {
        let Some(subject) = self.compared() else {
            return;
        };
        let verdict = match (content, &subject.baseline) {
            (SourceContent::Sha256(found), Some(baseline)) if found != *baseline => {
                Verdict::Changed(found)
            }
            (SourceContent::Sha256(found), _) => {
                subject.baseline = Some(found);
                Verdict::Same
            }
            // The start itself tells what is wrong with the source.
            _ if cause == Cause::Request => return,
            (SourceContent::Missing, _) => Verdict::Missing,
            (SourceContent::Unreadable(_), _) => Verdict::Unknown,
        };
        subject.unverified = verdict == Verdict::Unknown;
        if !ends_debugging(&verdict) {
            return;
        }
        if let (Cause::SameTarget, Verdict::Changed(found)) = (cause, verdict) {
            // A late notice of the save that this found is then no change any more.
            let target = subject.target.clone();
            self.start_anew(Subject::new(target, Some(found)), now);
        } else if self.next.take().is_none() {
            if self.session.is_some() {
                self.end(None);
            } else {
                self.result = None;
            }
        }
    }
}

/// Whether a session that atc did not end leaves a result. The user knows about a Stop.
fn is_result(kind: EndKind) -> bool {
    match kind {
        EndKind::Finished
        | EndKind::RuntimeError { .. }
        | EndKind::StartFailed
        | EndKind::Unidentified => true,
        // Only atc itself is a caller, and it knows when it ended a session.
        EndKind::StoppedInEditor | EndKind::EndedByCaller => false,
    }
}
