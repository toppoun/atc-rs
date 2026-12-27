//! A debugger for tests: it starts nothing, and what happens in its sessions is what a test adds.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use super::{DebugHub, DebugService, DebugSession, Outcome, SourceState, Target};
use crate::config::RunnerConfig;
use crate::debugger::{
    Completion, DebugCase, DebugTarget, DebuggerError, EndKind, EndReason, Event,
    ExecutionGeneration, OutputChunk, Phase, Reclaim, SourceContent, StartRequest, Stream,
    StreamState, ValuesSnapshot, ValuesView,
};
use crate::model::Problem;
use crate::source_name::SourceName;
use crate::tui::message::{RegisteredGenerations, RunScope};

/// Where the contests of [`target`] are. Nothing reads it.
const ROOT: &str = "/contests";

/// `source` of `problem` with the input of `sample`, in the generation `scope`.
pub(crate) fn target(scope: &RunScope, problem: &str, source: &str, sample: usize) -> Target {
    let task_id = task_id(scope.contest_id(), problem);
    let request = StartRequest {
        target: DebugTarget {
            contest_directory: PathBuf::from(ROOT).join(scope.contest_id()),
            contest_id: scope.contest_id().into(),
            labels: vec![problem.into()],
            problem: Problem {
                index: problem.into(),
                title: problem.into(),
                task_id: task_id.clone(),
                url: String::new(),
                sample_count: 3,
            },
            source: SourceName::fixture(&[problem], source),
        },
        sample: NonZeroUsize::new(sample).unwrap(),
        runner: RunnerConfig::default(),
    };
    Target::new(scope.target(&task_id), request)
}

pub(crate) fn task_id(contest_id: &str, problem: &str) -> String {
    format!("{contest_id}_{}", problem.to_ascii_lowercase())
}

pub(crate) fn path(contest_id: &str, source: &str) -> PathBuf {
    PathBuf::from(ROOT).join(contest_id).join(source)
}

#[derive(Default)]
pub(crate) struct StandIn {
    /// Every session that was started, in order.
    sessions: RefCell<Vec<Rc<StandInSession>>>,
    /// The next starts fail with this.
    pub(crate) start_error: RefCell<Option<String>>,
    /// Counts the failed ones as well.
    pub(crate) start_requests: Cell<usize>,
    sources: RefCell<HashMap<PathBuf, SourceContent>>,
    /// Sources whose reads are not answered before a test does it.
    stuck: RefCell<HashMap<PathBuf, Vec<SyncSender<SourceContent>>>>,
    pub(crate) reads: Cell<usize>,
    /// As on Windows. Without a test that asks for it, it is as on macOS.
    pub(crate) has_values: Cell<bool>,
    over: Rc<Cell<bool>>,
}

pub(crate) struct StandInSession {
    pub(crate) request: StartRequest,
    events: RefCell<VecDeque<Event>>,
    case: RefCell<Option<Arc<DebugCase>>>,
    /// What each run wrote. Only a run that was let start has an entry.
    written: RefCell<Vec<(ExecutionGeneration, [Written; 2])>>,
    /// How often some of it was copied.
    pub(crate) copies: Cell<usize>,
    /// What the session tells of the variables.
    pub(crate) values: RefCell<Option<ValuesSnapshot>>,
    /// How often its program stopped, for what is told of the variables.
    pub(crate) stops: Cell<u64>,
    /// What was asked for of them, without what is the same as the one before.
    pub(crate) views: RefCell<Vec<ValuesView>>,
    reclaims: Cell<bool>,
    pub(crate) ends: Cell<usize>,
    pub(crate) forces: Cell<usize>,
    /// The hub took [`Event::Completed`].
    completed: Cell<bool>,
    pub(crate) dropped: Cell<bool>,
    over: Rc<Cell<bool>>,
}

#[derive(Default)]
struct Written {
    bytes: Vec<u8>,
    dropped: u64,
    ended: bool,
}

impl StandIn {
    pub(crate) fn new() -> (Rc<Self>, DebugHub) {
        Self::with_generations(RegisteredGenerations::default())
    }

    /// `generations` are those of a run worker that exists already.
    pub(crate) fn with_generations(generations: RegisteredGenerations) -> (Rc<Self>, DebugHub) {
        let stand_in = Rc::new(Self::default());
        let mut hub = DebugHub::with_service(Box::new(Service(stand_in.clone())));
        hub.generations = generations;
        (stand_in, hub)
    }

    /// The test is over: from now on a session can be dropped before its end.
    pub(crate) fn finish(&self) {
        self.over.set(true);
    }

    #[track_caller]
    pub(crate) fn session(&self, index: usize) -> Rc<StandInSession> {
        self.sessions.borrow()[index].clone()
    }

    #[track_caller]
    pub(crate) fn last(&self) -> Rc<StandInSession> {
        self.sessions.borrow().last().unwrap().clone()
    }

    pub(crate) fn started(&self) -> usize {
        self.sessions.borrow().len()
    }

    /// A source is `content` from now on. Before the first write it is missing.
    pub(crate) fn write(&self, source: PathBuf, content: &str) {
        self.set(source, SourceContent::Sha256(content.into()));
    }

    pub(crate) fn set(&self, source: PathBuf, content: SourceContent) {
        self.sources.borrow_mut().insert(source, content);
    }

    /// The reads of `source` that begin from now on wait for [`Self::answer`].
    pub(crate) fn stick(&self, source: PathBuf) {
        self.stuck.borrow_mut().entry(source).or_default();
    }

    /// The number of reads of `source` that wait.
    pub(crate) fn waiting(&self, source: &PathBuf) -> usize {
        self.stuck.borrow().get(source).map_or(0, Vec::len)
    }

    /// Answers the one read of `source` that waits. `None` ends it without an answer.
    #[track_caller]
    pub(crate) fn answer(&self, source: &PathBuf, content: Option<SourceContent>) {
        let mut stuck = self.stuck.borrow_mut();
        let waiting = stuck.get_mut(source).unwrap();
        assert_eq!(waiting.len(), 1);
        let answer = waiting.pop().unwrap();
        if let Some(content) = content {
            answer.send(content).unwrap();
        }
    }
}

struct Service(Rc<StandIn>);

impl DebugService for Service {
    fn start(&self, request: StartRequest) -> io::Result<Box<dyn DebugSession>> {
        self.0.start_requests.update(|count| count + 1);
        if let Some(error) = &*self.0.start_error.borrow() {
            return Err(io::Error::other(error.clone()));
        }
        let session = Rc::new(StandInSession {
            request,
            events: RefCell::default(),
            case: RefCell::default(),
            written: RefCell::default(),
            copies: Cell::default(),
            values: RefCell::default(),
            stops: Cell::default(),
            views: RefCell::default(),
            reclaims: Cell::default(),
            ends: Cell::default(),
            forces: Cell::default(),
            completed: Cell::default(),
            dropped: Cell::default(),
            over: self.0.over.clone(),
        });
        self.0.sessions.borrow_mut().push(session.clone());
        Ok(Box::new(Handle(session)))
    }

    fn read_source(&self, source: PathBuf) -> Receiver<SourceContent> {
        self.0.reads.update(|count| count + 1);
        let (sender, receiver) = sync_channel(1);
        if let Some(waiting) = self.0.stuck.borrow_mut().get_mut(&source) {
            waiting.push(sender);
            assert_eq!(waiting.len(), 1, "a second read of {}", source.display());
            return receiver;
        }
        let sources = self.0.sources.borrow();
        let content = sources.get(&source).cloned();
        sender
            .send(content.unwrap_or(SourceContent::Missing))
            .unwrap();
        receiver
    }

    fn has_values(&self) -> bool {
        self.0.has_values.get()
    }
}

struct Handle(Rc<StandInSession>);

impl DebugSession for Handle {
    fn next_event(&self) -> Option<Event> {
        let event = self.0.events.borrow_mut().pop_front();
        if matches!(event, Some(Event::Completed(_))) {
            self.0.completed.set(true);
        }
        event
    }

    fn case(&self) -> Option<Arc<DebugCase>> {
        self.0.case.borrow().clone()
    }

    fn output(
        &self,
        generation: ExecutionGeneration,
        stream: Stream,
        offset: usize,
        max: usize,
    ) -> Option<OutputChunk> {
        let written = self.0.written.borrow();
        let (_, streams) = written.iter().find(|(it, _)| *it == generation)?;
        let written = &streams[stream as usize];
        let start = offset.min(written.bytes.len());
        let end = start.saturating_add(max).min(written.bytes.len());
        if end > start {
            self.0.copies.update(|count| count + 1);
        }
        Some(OutputChunk {
            bytes: written.bytes[start..end].to_vec(),
            next: end,
            state: if written.ended {
                StreamState::Ended
            } else {
                StreamState::Connected
            },
            dropped: written.dropped,
        })
    }

    fn values(&self) -> Option<ValuesSnapshot> {
        self.0.values.borrow().clone()
    }

    fn show_values(&self, view: ValuesView) -> u64 {
        let mut views = self.0.views.borrow_mut();
        if *views.last().unwrap_or(&ValuesView::default()) != view {
            views.push(view);
        }
        views.len() as u64
    }

    fn end(&self) {
        self.0.ends.update(|count| count + 1);
    }

    fn force(&self) {
        self.0.forces.update(|count| count + 1);
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.0.dropped.set(true);
        // The drop of a real one would wait for the end.
        if !std::thread::panicking() && !self.0.over.get() {
            assert!(self.0.completed.get(), "dropped before its end");
        }
    }
}

impl StandInSession {
    pub(crate) fn add(&self, event: Event) {
        if let Event::Launching { generation } = event {
            let mut written = self.written.borrow_mut();
            written.push((generation, Default::default()));
        }
        self.events.borrow_mut().push_back(event);
    }

    /// The last run writes `bytes`.
    #[track_caller]
    pub(crate) fn write(&self, stream: Stream, bytes: impl AsRef<[u8]>) {
        self.with_last(stream, |it| it.bytes.extend_from_slice(bytes.as_ref()));
    }

    /// `count` more bytes of it were not kept.
    #[track_caller]
    pub(crate) fn drop_output(&self, stream: Stream, count: u64) {
        self.with_last(stream, |it| it.dropped += count);
    }

    /// The last run closes both streams.
    #[track_caller]
    pub(crate) fn close_output(&self) {
        for stream in [Stream::Stdout, Stream::Stderr] {
            self.with_last(stream, |it| it.ended = true);
        }
    }

    #[track_caller]
    fn with_last(&self, stream: Stream, change: impl FnOnce(&mut Written)) {
        let mut written = self.written.borrow_mut();
        change(&mut written.last_mut().expect("a run").1[stream as usize]);
    }

    pub(crate) fn pending(&self) -> usize {
        self.events.borrow().len()
    }

    /// The program was built from `content`, and the session is offered to the editor.
    pub(crate) fn publish(&self, content: &str) {
        *self.case.borrow_mut() = Some(Arc::new(DebugCase {
            input: format!("input {}", self.request.sample),
            expected: format!("expected {}", self.request.sample),
            source: PathBuf::new(),
            source_sha256: content.into(),
        }));
        self.add(Event::Published);
    }

    /// Its end is decided, and what is left is looked at: the last event before the completion.
    pub(crate) fn reclaim(&self) {
        assert!(!self.reclaims.replace(true), "told once");
        self.add(Event::Reclaiming {
            reason: EndReason::Finished,
            awaits_launch: false,
        });
    }

    pub(crate) fn complete(&self, kind: EndKind) {
        self.complete_with(kind, Reclaim::Reclaimed);
    }

    /// Like the real one, a session that was published tells [`Event::Reclaiming`] before, and one
    /// that was not does not (E6 and E7 of DBG2_DESIGN.md).
    pub(crate) fn complete_with(&self, kind: EndKind, reclaim: Reclaim) {
        self.complete_for(EndReason::Finished, kind, reclaim);
    }

    /// Nothing of it was started, for this reason.
    pub(crate) fn fail(&self, reason: DebuggerError) {
        let reason = EndReason::NotPrepared(reason);
        self.complete_for(reason, EndKind::StartFailed, Reclaim::Reclaimed);
    }

    pub(crate) fn complete_for(&self, reason: EndReason, kind: EndKind, reclaim: Reclaim) {
        if self.case.borrow().is_some() && !self.reclaims.get() {
            self.reclaim();
        }
        self.add(Event::Completed(Completion {
            reason,
            kind,
            reclaim,
        }));
    }
}

impl DebugHub {
    /// What is debugged, what comes next, or what is left, in words. A `!` stands behind a source
    /// that is not that of the program any more, and a `?` behind one that could not be compared.
    pub(crate) fn describe(&self) -> String {
        let name = |subject: &super::Subject| {
            format!(
                "{}/{}#{}{}",
                subject.target.run.scope.contest_id(),
                subject.target.source().file_name(),
                subject.target.sample(),
                match subject.source {
                    SourceState::Current => "",
                    SourceState::Outdated => "!",
                    SourceState::Unverified => "?",
                }
            )
        };
        match (&self.session, &self.next, &self.result) {
            (Some(active), None, None) if active.ending.is_none() => {
                let state = if matches!(active.snapshot.phase, Phase::Reclaiming { .. }) {
                    "reclaiming"
                } else {
                    "running"
                };
                format!("{state} {}", name(&active.subject))
            }
            (Some(active), None, None) => {
                // Without a request to end it, it was only stopped in the editor.
                let asked = active.ending.as_ref().is_some_and(|ending| ending.asked);
                let state = if asked { "ending" } else { "stopped" };
                format!("{state} {}", name(&active.subject))
            }
            (Some(active), Some(next), None) => {
                assert!(active.ending.as_ref().is_some_and(|ending| ending.asked));
                format!("ending {} then {}", name(&active.subject), name(next))
            }
            (None, Some(next), None) => format!("waiting {}", name(next)),
            (None, None, Some(result)) => {
                let outcome = match &result.outcome {
                    Outcome::Ended { completion, .. } => format!("{:?}", completion.kind),
                    Outcome::NotStarted(reason) => reason.to_string(),
                    Outcome::GenerationEnded => "generation ended".into(),
                };
                format!("result {}: {outcome}", name(&result.subject))
            }
            (None, None, None) => "nothing".into(),
            _ => panic!("a result beside a session or a next target"),
        }
    }

    pub(crate) fn warning_count(&self) -> usize {
        self.warnings.len()
    }
}
