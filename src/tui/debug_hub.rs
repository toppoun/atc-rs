//! The interactive debugging of one Workspace runtime.
//!
//! [`DebugHub`] knows what is debugged now, what starts next, how the last session ended, and what
//! may be left of earlier ones. Like the submissions it belongs to the Workspace runtime and not to
//! a view: it goes on while other problems or contests are shown, and in Workspace Home. It knows
//! neither the screen nor the keys.
//!
//! All of it happens in [`DebugHub::poll`], which never waits and touches no file. What the user or
//! a save asks for in between only changes what the next `poll` does, so that whatever ends a
//! generation of runs in the same turn comes before a start.
//!
//! The normal tests are none of its business: they run beside a session, in whatever state that is.
//!
//! ```text
//!         start            end asked for           completed
//! nothing ─────▶ running ───────────────▶ ending ───────────▶ nothing, maybe with a result
//!                   ▲                       │ with a next target
//!                   └───────────────────────┘
//! ```
//!
//! What the user certainly stopped in the editor is ending as well, though nobody asked for the end:
//! it leaves no result, and the view need not wait for what is left of it. Whatever needs the end
//! then (a next target, a view that is left, the end of atc) asks for it, because the user can still
//! restart the program in the editor. If they do that before anything asked, it is running again.
//!
//! A session can also end by itself. While what is left of it is looked at then, it still counts as
//! running, because its result may stay.
//!
//! A request to debug always starts anew, from the build, whatever is debugged and whatever is in
//! the source.
//!
//! A save ends nothing. It only decides what is told about the source: whether it still is what the
//! program was made from. That is told from the content alone, never from the time or the order of
//! the notices, because a notice of a save from before the start can come after it. Until the
//! source was read again, what was told before stays. Nothing ever waits for that.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::debugged_source::DebuggedSource;
use super::message::{RegisteredGenerations, RunScope, RunTarget};
use crate::debugger::{
    self, Completion, DebugCase, DebuggerError, EndKind, EndReason, Event, ExecutionGeneration,
    OutputChunk, Phase, PrepareStep, Reclaim, SessionHandle, SessionSnapshot, SourceContent,
    StartRequest, Stream, ValuesSnapshot, ValuesView,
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

/// When a source that does not settle counts as unreadable, from the last reason to look at it. A
/// save right before that gets the whole time again.
const SETTLE_LIMIT: Duration = Duration::from_secs(5);

/// What the hub needs of the debugger. Tests have their own.
pub(crate) trait DebugService {
    /// Returns at once. Fails only when nothing was started.
    fn start(&self, request: StartRequest) -> io::Result<Box<dyn DebugSession>>;

    /// Returns at once. The answer comes once; a channel that is disconnected without it means that
    /// the source cannot be read.
    fn read_source(&self, source: PathBuf) -> Receiver<SourceContent>;

    /// Whether sessions tell the variables of the program on this system.
    fn has_values(&self) -> bool;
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
    /// The variables, as far as the last [`Self::show_values`] asked for them.
    fn values(&self) -> Option<ValuesSnapshot>;
    /// What of the variables is wanted from now on. The same as before does nothing. Returns the
    /// number of the view.
    fn show_values(&self, view: ValuesView) -> u64;
    fn end(&self);
    fn force(&self);
}

/// The debugger of this process.
pub(crate) struct Debugger {
    /// Makes the end of the terminal end the sessions first. macOS does not hear of it yet.
    #[cfg(windows)]
    pub(crate) end_with_the_terminal: fn() -> io::Result<()>,
}

impl Default for Debugger {
    fn default() -> Self {
        Self {
            #[cfg(windows)]
            end_with_the_terminal: debugger::end_with_the_terminal,
        }
    }
}

impl DebugService for Debugger {
    fn start(&self, request: StartRequest) -> io::Result<Box<dyn DebugSession>> {
        // Only here, so that nothing changes for an atc that debugs nothing. A failure is no reason
        // not to debug: the end of the terminal then ends atc at once, as it does without this.
        #[cfg(windows)]
        let _ = (self.end_with_the_terminal)();
        // The loops look at the hub in every turn, so nothing has to wake them.
        debugger::start(request, None).map(|session| Box::new(session) as _)
    }

    fn read_source(&self, source: PathBuf) -> Receiver<SourceContent> {
        debugger::read_source(source)
    }

    fn has_values(&self) -> bool {
        // On macOS nothing reads them yet.
        cfg!(windows)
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

    fn values(&self) -> Option<ValuesSnapshot> {
        SessionHandle::values(self)
    }

    fn show_values(&self, view: ValuesView) -> u64 {
        SessionHandle::show_values(self, view)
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
}

/// What the last look at a source told.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceState {
    /// It is what the program was made from, or there is no program to compare it with.
    #[default]
    Current,
    /// It is something else, or it is not there any more.
    Outdated,
    /// Nobody knows what is in it.
    Unverified,
}

/// A target with what is known about its source. It stays together from the request to the result.
#[derive(Debug, Clone)]
struct Subject {
    target: Target,
    /// The SHA-256 of the source that the program was made from, or could not be. Unknown before the
    /// end of the build, and then nothing is told about the source.
    built_from: Option<String>,
    source: SourceState,
}

impl Subject {
    fn new(target: Target) -> Self {
        Self {
            target,
            built_from: None,
            source: SourceState::default(),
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

impl DebugResult {
    /// Its source is not compared with anything: the contest may be another one there by now.
    fn generation_ended(target: Target) -> Self {
        Self {
            subject: Subject::new(target),
            outcome: Outcome::GenerationEnded,
        }
    }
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
    pub(crate) source: SourceState,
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

/// The one look at a source that is in progress. It belongs to what [`DebugHub::compared`] returns.
struct Check {
    source: PathBuf,
    deadline: Instant,
    /// The last answer, with the time it was seen.
    last: Option<(SourceContent, Instant)>,
}

struct Read {
    answer: Receiver<SourceContent>,
    /// It began after everything that the check has to see.
    wanted: bool,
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
    /// Told by the run workers which generations of runs have not ended.
    generations: RegisteredGenerations,
    /// Shared with the watcher.
    saves: DebuggedSource,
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
        Self::with_service(Box::<Debugger>::default())
    }
}

impl DebugHub {
    pub(crate) fn with_service(service: Box<dyn DebugService>) -> Self {
        Self {
            service,
            generations: RegisteredGenerations::default(),
            saves: DebuggedSource::default(),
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
    pub(crate) fn generations(&self) -> RegisteredGenerations {
        self.generations.clone()
    }

    /// For the watcher of the same runtime. A mark there has its effect with the next `poll`.
    pub(crate) fn debugged_source(&self) -> DebuggedSource {
        self.saves.clone()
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
            source: subject.source,
            state,
            followed,
        })
    }

    /// Whether there are or will be variables of [`Self::target`]: this system has them, and it is
    /// not over.
    pub(crate) fn may_have_values(&self) -> bool {
        self.service.has_values() && (self.next.is_some() || self.running().is_some())
    }

    /// The session of [`Self::target`] while it is not over.
    fn debugged(&self) -> Option<&Active> {
        self.running().filter(|_| self.next.is_none())
    }

    /// The variables of [`Self::target`], with the number of the session that tells them.
    pub(crate) fn values(&self) -> Option<(u64, ValuesSnapshot)> {
        let followed = &self.debugged()?.followed;
        Some((followed.number, followed.session.values()?))
    }

    /// What of them is wanted from now on. Returns the numbers of the session and of the view.
    pub(crate) fn show_values(&self, view: ValuesView) -> Option<(u64, u64)> {
        let followed = &self.debugged()?.followed;
        Some((followed.number, followed.session.show_values(view)))
    }

    /// Whether the program of [`Self::target`] was let run. It may stand in the debugger.
    pub(crate) fn program_runs(&self) -> bool {
        (self.debugged()).is_some_and(|active| matches!(active.snapshot.phase, Phase::Running(_)))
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

    /// Debugs `target` from the build on, after the end of what is debugged now, also if that is the
    /// same. It takes the place of everything before it, so of several requests the last one counts.
    pub(crate) fn start(&mut self, target: Target) -> Result<(), GenerationEnded> {
        if !self.generations.is_registered(&target.run.scope) {
            return Err(GenerationEnded);
        }
        self.end(None);
        self.drop_check();
        self.result = None;
        self.next = Some(Subject::new(target));
        Ok(())
    }

    /// Ends what is debugged, and forgets the next target and the result. The warnings stay.
    pub(crate) fn dismiss(&mut self) {
        self.leave(|_| true);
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
        self.next.take_if(|next| ends(next));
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
        self.next = None;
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
        for _ in 0..EVENTS_PER_POLL {
            let Some(event) =
                (self.session.as_ref()).and_then(|it| it.followed.session.next_event())
            else {
                break;
            };
            self.apply(event, now);
        }
        // Taken before the source is read, so a save after that comes with the next mark. One that is
        // too early to be compared is not missed: the end of the build and each run look as well.
        if self.saves.take_changed() {
            self.look(now);
        }
        if let Some(content) = self.advance_check(now) {
            self.compare(content);
        }
        self.begin_next();
        self.want_saves();
    }

    /// Asks the watcher for the saves of what is debugged or left.
    fn want_saves(&self) {
        let subject = (self.session.as_ref().map(|active| &active.subject))
            .or(self.result.as_ref().map(|result| &result.subject));
        let target = subject.map(|subject| &subject.target);
        (self.saves).want(target.map(|target| (target.contest_id(), target.source())));
    }

    /// The session while it is not ending.
    fn running(&self) -> Option<&Active> {
        self.session
            .as_ref()
            .filter(|active| active.ending.is_none())
    }

    /// What its source is compared with. Not an ending session, which nobody sees, and not the next
    /// target, which takes what is there when it starts.
    fn compared(&mut self) -> Option<&mut Subject> {
        let subject = match &mut self.session {
            Some(active) => active.ending.is_none().then_some(&mut active.subject),
            None => self.result.as_mut().map(|result| &mut result.subject),
        };
        subject.filter(|subject| subject.built_from.is_some())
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

    /// Starts the next target as soon as the session is over. Whether its source is there is a
    /// matter of the debugger, which says what is wrong.
    fn begin_next(&mut self) {
        if self.session.is_some() {
            return;
        }
        let Some(subject) = self.next.take() else {
            return;
        };
        if !self.generations.is_registered(&subject.target.run.scope) {
            self.result = Some(DebugResult::generation_ended(subject.target));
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
        let ended = |subject: &Subject| !self.generations.is_registered(&subject.target.run.scope);
        let left = DebugResult::generation_ended;
        if let Some(next) = self.next.take_if(|next| ended(next)) {
            match self.session.as_mut().and_then(|it| it.ending.as_mut()) {
                Some(ending) => ending.leaves = Some(left(next.target)),
                None => self.result = Some(left(next.target)),
            }
        } else if let Some(active) = self.running().filter(|active| ended(&active.subject)) {
            let target = active.subject.target.clone();
            self.end(Some(left(target)));
        } else if let Some(result) = self.result.take_if(|result| {
            ended(&result.subject) && !matches!(result.outcome, Outcome::GenerationEnded)
        }) {
            self.drop_check();
            self.result = Some(left(result.subject.target));
        }
        // Stopped in the editor: the user could still restart it there. For any other end this asks
        // for nothing.
        if self.session.as_ref().is_some_and(|active| {
            let scope = &active.subject.target.run.scope;
            active.ending.is_some() && !self.generations.is_registered(scope)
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
            Event::Published => self.built(now),
            Event::StoppedInEditor => self.stopped_in_editor(),
            Event::Launching { .. } => {
                self.restarted_in_editor();
                // What was saved while it was stopped was not compared.
                self.look(now);
            }
            Event::Completed(completion) => {
                self.completed(completion);
                self.look(now);
            }
            _ => {}
        }
    }

    /// The user stopped it in the editor. What is left of it goes on in the background: the end is
    /// not asked for.
    fn stopped_in_editor(&mut self) {
        if self.running().is_none() {
            return;
        }
        self.drop_check();
        if let Some(active) = &mut self.session {
            active.ending = Some(Ending::default());
        }
    }

    /// Another run was let start. The user restarted what they had stopped, unless atc wants its end
    /// by now.
    fn restarted_in_editor(&mut self) {
        if let Some(active) = &mut self.session {
            active.ending.take_if(|ending| !ending.asked);
        }
    }

    fn completed(&mut self, completion: Completion) {
        // What it was compared with may go, or become known only now.
        self.drop_check();
        let Some(Active {
            mut subject,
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
        if let EndReason::NotPrepared(DebuggerError::Build { source_sha256, .. }) =
            &completion.reason
        {
            subject.built_from = Some(source_sha256.to_string());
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
            self.result = result;
        }
    }

    /// The program was built. From now on its source is compared with what it was built from.
    fn built(&mut self, now: Instant) {
        if let Some(active) = &mut self.session {
            active.subject.built_from =
                (active.followed.case()).map(|case| case.source_sha256.clone());
        }
        self.look(now);
    }

    /// Looks at the source of [`Self::compared`], if that is anything. A look in progress starts
    /// over, with all of its time.
    fn look(&mut self, now: Instant) {
        let Some(source) = self.compared().map(|subject| subject.target.path()) else {
            return;
        };
        self.drop_check();
        self.check = Some(Check {
            source,
            deadline: now + SETTLE_LIMIT,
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
    fn advance_check(&mut self, now: Instant) -> Option<SourceContent> {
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
        if let Some(content) = found {
            if check
                .last
                .as_ref()
                .is_some_and(|(last, _)| *last == content)
            {
                self.drop_check();
                return Some(content);
            }
            check.last = Some((content, now));
        }
        if now >= check.deadline {
            self.drop_check();
            let reason = "the source did not settle in time".to_owned();
            return Some(SourceContent::Unreadable(reason));
        }
        self.read_for_check(now);
        None
    }

    /// The end of a check: `content` is what is in the source of [`Self::compared`].
    fn compare(&mut self, content: SourceContent) {
        if let Some(subject) = self.compared() {
            subject.source = match content {
                SourceContent::Sha256(found)
                    if subject.built_from.as_deref() == Some(found.as_str()) =>
                {
                    SourceState::Current
                }
                SourceContent::Sha256(_) | SourceContent::Missing => SourceState::Outdated,
                SourceContent::Unreadable(_) => SourceState::Unverified,
            };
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
