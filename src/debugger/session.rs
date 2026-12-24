//! The state of one debug session, without any I/O.
//!
//! The owner feeds [`Input`]s in and carries out the returned [`Action`]s. Every decision
//! about which adapter and which execution generation is current is made here. Whether the
//! debugged program is running or stopped is not part of this state: the adapter knows.
//!
//! An execution generation ends twice. It *expires* here as soon as the next one is
//! requested or its adapter is replaced, and from then on its notices are ignored. That its
//! processes are gone is established separately, by looking at the whole adapter.
//!
//! A run is asked for with a numbered file. What becomes of it are separate facts:
//!
//! 1. Its *number* is that of the file. Whoever asks takes the first unused one, so a number is
//!    never used twice. Only this module counts them: the owner reads the file that
//!    [`Session::next_request`] names and no other.
//! 2. That it was *read* decides nothing. It may take a moment until it is known whose it is.
//!    Until then, the files after it are not read.
//! 3. It is *decided* once it gets a run or is refused. Either way its number is used up.
//! 4. The *run* that it gets has the same number. A refused one has none.
//! 5. The program of a run is *allowed* to run later, with [`Action::Proceed`].
//!
//! A Restart takes one of two ways, and [`Restarts`] alone decides which:
//!
//! - The adapter handles it and asks for the next generation. A session then has one adapter,
//!   and its end is the end of the session.
//! - The editor ends the adapter and starts another one. Only an announced Restart does that.
//!   Until the next adapter is there, the session is *between* two of them, and the next
//!   program may start only once nothing of the adapter before it runs any more.
//!
//! In the first way, the editor counts the restarts of the adapter, and that tells which run it
//! means only if every request since the first has got one. So a request that is refused ends the
//! session with a failure. In the second way, each run belongs to its own adapter, so the
//! session goes on, and there is no run with the number of the refused request.

use std::time::{Duration, Instant};

use super::adapter::Restarts;
use super::bridge::{
    AdapterEnd, EditorEvent, EditorNotice, GenerationRequest, MAX_PENDING_STATUS, RequestFile,
    StopCause,
};
use super::types::{
    AdapterInstanceId, EditorStart, EndKind, EndReason, Event, ExecutionGeneration, Nonce,
    RequestNumber, SessionId,
};

/// How many requests for a run one session decides. Bounds its files.
const MAX_REQUESTS: u32 = 1000;

/// From the request of a generation by a new adapter until nothing of the one before it runs any
/// more (`Limits::settle`, DBG1_WINDOWS_SPEC.md 4.4).
pub(super) const SETTLE_LIMIT: Duration = Duration::from_secs(5);

/// How many adapters after the current one what the editor says is kept for, before their hosts
/// are seen. The editor writes at most this many notices that are not read yet.
const KEPT_AHEAD: u32 = MAX_PENDING_STATUS;

/// Why a run of an adapter that the editor replaces is refused.
const RESTARTED: &str = "the program is restarted";

/// Why a run of an adapter that the editor stops gets no permission.
const STOPPED: &str = "the debug session is being stopped in the editor";

/// An adapter that was ended because the session is over.
const STOPPED_ON_REQUEST: Option<AdapterEnd> = Some(AdapterEnd::Stopped {
    cause: StopCause::Asked,
});

/// How long each step may take.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// From the request until an editor window claims it.
    pub(super) claim: Duration,
    /// From a refusal of one window until another may still claim.
    pub(super) other_window: Duration,
    /// From the claim until the adapter host starts.
    pub(super) adapter: Duration,
    /// From the answer to a generation request until the program is created. macOS may show
    /// an authorization dialog meanwhile.
    pub(super) launch: Duration,
    /// Until both output streams of a created program are connected.
    pub(super) connect: Duration,
    /// Until a created program is guarded. Longer than the hook itself waits, so that its
    /// reason arrives first.
    pub(super) guard: Duration,
    /// From a Restart in the editor until the next generation is requested.
    pub(super) restart: Duration,
    /// From reading a request until it is known whose it is: its host may not have been seen
    /// yet, or the Restart that it belongs to. Other deadlines do not wait for this, so it is
    /// shorter than `settle`, which counts from the same moment.
    pub(super) decide: Duration,
    /// From the request of a generation by a new adapter until nothing of the one before it
    /// runs any more. Shorter than the adapter's side waits for its answer.
    pub(super) settle: Duration,
    /// From the request to stop until the adapter is ended without the editor.
    pub(super) stop: Duration,
    /// The same when the editor itself started to disconnect.
    pub(super) disconnect: Duration,
    /// From the forced end until the host must have reported.
    pub(super) report: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            claim: Duration::from_secs(15),
            other_window: Duration::from_secs(2),
            adapter: Duration::from_secs(30),
            launch: Duration::from_secs(60),
            connect: Duration::from_secs(5),
            guard: Duration::from_secs(15),
            restart: Duration::from_secs(20),
            decide: Duration::from_secs(3),
            settle: SETTLE_LIMIT,
            stop: Duration::from_secs(5),
            disconnect: Duration::from_secs(10),
            report: Duration::from_secs(15),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Input {
    /// An editor window created the claim.
    Claimed,
    /// An editor window that shows the Contest refused.
    Refused(String),
    Notice(EditorNotice),
    /// The editor tells the adapter that it calls `start` to end, not for a Restart
    /// ([`EditorEvent::Disconnecting`]). The owner passes this as soon as it has read the notice,
    /// ahead of what it read with it: from then on, no program of that adapter is allowed to run.
    /// The notice itself follows in its place, after its causes, and only it decides what the
    /// end means. A notice about another adapter than the current one changes nothing here.
    StopNoticed {
        start: EditorStart,
        /// The launch had failed, or the program had ended, before the editor told the adapter to end:
        /// a failure of the start that was read together with this came first.
        after_end: bool,
    },
    AdapterStarted {
        adapter: AdapterInstanceId,
        nonce: Nonce,
        start: EditorStart,
    },
    /// No host registers with this adapter number any more: its owner gave it up. The numbers are
    /// passed on in order, each either as this or as [`Input::AdapterStarted`]. Only Windows gives
    /// numbers up.
    #[cfg_attr(not(windows), allow(dead_code))]
    Skipped {
        adapter: AdapterInstanceId,
    },
    /// The host of this adapter released its lock. `end` is how the adapter ended as far as
    /// the system can tell, and `None` when its host was lost.
    AdapterFinished {
        adapter: AdapterInstanceId,
        end: Option<AdapterEnd>,
    },
    /// What was found of an adapter that [`Session::settling`] named.
    Settled {
        adapter: AdapterInstanceId,
        found: Settled,
    },
    /// What was found in the file of [`Session::next_request`]. Any other number is not looked
    /// at: that request is decided, or not yet its turn.
    RequestRead {
        number: RequestNumber,
        file: RequestFile,
    },
    /// The owner could not prepare the streams of this generation.
    PreparationFailed {
        generation: ExecutionGeneration,
        message: String,
    },
    Launched {
        generation: ExecutionGeneration,
        nonce: Nonce,
        pid: i32,
    },
    LaunchFailed {
        generation: ExecutionGeneration,
        nonce: Nonce,
        message: String,
    },
    /// Both output streams of this generation have a writer.
    StreamsConnected {
        generation: ExecutionGeneration,
    },
    /// A guard watches the program of this generation.
    Guarded {
        generation: ExecutionGeneration,
        nonce: Nonce,
    },
    /// The adapter lost its program after `restarts` restarts.
    ProgramLost {
        start: EditorStart,
        restarts: u32,
    },
    /// The editor told that the program ended after `restarts` restarts, but the exit code that it
    /// told is not known to be that of the program, and the system told the owner no other one.
    #[cfg_attr(not(windows), allow(dead_code))]
    ExitUnknown {
        start: EditorStart,
        restarts: u32,
    },
    /// The guard of this generation's program is lost, so the program was ended.
    Unguarded {
        generation: ExecutionGeneration,
        nonce: Nonce,
    },
    /// The caller asks for the end. `force` skips the editor.
    End {
        force: bool,
    },
    /// The owner itself cannot continue.
    Failed(String),
    Tick,
}

/// What is left of an adapter that another one replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Settled {
    /// It is confirmed that nothing of it runs.
    Gone,
    /// That cannot be confirmed, and another look will not change it.
    Never(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    /// Create the streams of this generation and answer the request.
    Prepare(GenerationRequest),
    /// Answer the request in this file with a refusal.
    Refuse {
        number: RequestNumber,
        request: GenerationRequest,
        message: String,
    },
    /// Stop reading the streams of this generation.
    Expire(ExecutionGeneration),
    /// Let the created program run.
    Proceed {
        generation: ExecutionGeneration,
        nonce: Nonce,
    },
    /// Tell the hook to end the created program.
    Deny {
        generation: ExecutionGeneration,
        nonce: Nonce,
        message: String,
    },
    AskEditorToStop,
    /// Give up the owner lock. The adapter host and the guards then end every process.
    ReleaseOwnership,
    Notify(Event),
    /// The session is over. Nothing follows.
    Finish(End),
}

/// How a session ended. Both parts are decided at the same place: the reason alone does not tell
/// a Stop from the end of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct End {
    pub(super) reason: EndReason,
    pub(super) kind: EndKind,
}

impl End {
    fn new(reason: EndReason, kind: EndKind) -> Self {
        Self { reason, kind }
    }

    /// The reason says all that is known.
    fn unidentified(reason: EndReason) -> Self {
        Self::new(reason, EndKind::Unidentified)
    }
}

#[derive(Debug)]
enum Stage {
    Requested {
        until: Instant,
    },
    Claimed {
        until: Instant,
    },
    Attached(Adapter),
    /// This adapter ended for a Restart, and the next one is not there yet. Only with
    /// [`Restarts::NewAdapter`]. [`Session::restart_by`] limits how long this may take.
    Between(Adapter),
    Finished,
}

#[derive(Debug)]
struct Adapter {
    id: AdapterInstanceId,
    nonce: Nonce,
    start: EditorStart,
    /// The first generation that it asked for. Its own restarts count from there.
    first: Option<ExecutionGeneration>,
    /// The editor announced that it ends this adapter and starts another one.
    /// Only with [`Restarts::NewAdapter`].
    is_replaced: bool,
    /// The editor announced that it ends this adapter for a Stop or after the end of the
    /// program. Not that its debug session is over: that comes after the adapter ended.
    is_disconnected: bool,
    /// The editor told it to end, not for a Restart, as far as the owner has read
    /// ([`Input::StopNoticed`]), which can be before `is_disconnected`. None of its programs is
    /// allowed to run from then on, and none of its requests gets a run.
    is_stopped: bool,
    /// The notice of that was read together with what is handled before it, and nothing tells that
    /// the start had failed by then (`after_end`). Until it is handled in its place, nobody can tell
    /// whether a failure came before the Stop or of it.
    is_order_unknown: bool,
    /// A run of it was on its way when the editor stopped it, before it was allowed to run, or it
    /// asked for one afterwards: what comes of that run is the Stop, not a failure to start it.
    /// Known only once the notice was handled in its place, so that a failure that came before it
    /// still counts.
    withheld: bool,
    /// The first thing that the editor told it to end for was certainly a Stop of the user
    /// ([`EditorNotice::certain`]).
    stopped_by_user: bool,
    /// The editor said that it could not start its debug session before it told this adapter to
    /// end. Said later, it can be what a Stop during the start looks like.
    failed_to_start: bool,
    /// When to end it without the editor, which told it to end. Another adapter has nothing
    /// to do with this deadline.
    disconnect_by: Option<Instant>,
}

#[derive(Debug)]
struct Generation {
    id: ExecutionGeneration,
    nonce: Nonce,
    stage: GenerationStage,
    /// Why the hook gave up on it. It can do that even after it was allowed to run.
    failure: Option<String>,
    /// The program certainly ended by itself with this code ([`EditorNotice::certain`]), before the
    /// editor, atc, or a Restart ended it.
    exit_code: Option<i64>,
    /// Nothing is accepted for it any more. It stays here until the next one is requested: that
    /// a run expired and none followed it tells how the session ended.
    is_expired: bool,
    /// The hook was told that it does not run: its request was refused, or its program was denied
    /// the permission. It is never allowed to run after that.
    is_denied: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum GenerationStage {
    /// The request of a new adapter was accepted. It is answered once nothing of the adapter
    /// before it runs any more.
    Held {
        request: GenerationRequest,
        until: Instant,
    },
    /// The streams are ready; the program is being created.
    Prepared { until: Instant },
    /// The program exists, stopped before its first instruction. It may run once both its
    /// streams are connected and it is guarded.
    Created {
        pid: i32,
        since: Instant,
        connected: bool,
        guarded: bool,
    },
    /// The program was allowed to run.
    Active,
}

/// A request that was read, but of which nobody can tell yet whose it is.
#[derive(Debug)]
struct Undecided {
    number: RequestNumber,
    request: GenerationRequest,
    read_at: Instant,
    /// Never after a deadline that ran already when it was read.
    until: Instant,
}

/// What is to become of a request.
#[derive(Debug)]
enum Verdict {
    /// It gets a run.
    Accept,
    /// It gets none, for this reason.
    Refuse(String),
    /// It gets none, because the editor stops its adapter. That is no failure of the session.
    Stopped,
    /// This has to be known first.
    Wait(&'static str),
}

/// What the editor said about the next adapter of a Restart before its host was seen, and
/// when it was read.
#[derive(Debug)]
struct Early {
    start: EditorStart,
    kind: Dismissal,
    /// [`EditorNotice::certain`].
    certain: bool,
    at: Instant,
}

/// The editor ends an adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dismissal {
    /// For a Stop, or after the end of the program.
    Stop,
    /// For a Restart, with another adapter after it.
    Restart,
}

#[derive(Debug)]
struct Ending {
    /// [`EndReason::Finished`] is only assumed here: the editor disconnected, but the adapter
    /// has not ended. [`Session::ended`] decides.
    end: End,
    /// When to end without the editor. `None` once that happened: this session has then given
    /// up its owner lock on purpose.
    force_at: Option<Instant>,
    report_by: Option<Instant>,
}

#[derive(Debug)]
pub(super) struct Session {
    id: SessionId,
    limits: Limits,
    restarts: Restarts,
    stage: Stage,
    refusal: Option<String>,
    /// Why the editor did not start its debug session.
    start_failure: Option<String>,
    generation: Option<Generation>,
    /// The last request that was decided, 0 before the first. This is the only count of them.
    decided: RequestNumber,
    /// The request after that one, if it was read already. At most one waits here.
    undecided: Option<Undecided>,
    /// The last adapter whose host was seen, whether it became the current one or not. A request
    /// of a later one can be read before its host is seen.
    registered: AdapterInstanceId,
    /// Numbers that no host registers with, because the owner gave them up. An adapter after them
    /// still follows the one before them.
    skipped: Vec<AdapterInstanceId>,
    restart_by: Option<Instant>,
    /// A new adapter whose Restart was not announced yet. The announcement was written before
    /// this adapter started, but the two can be read in the other order. Without one, this
    /// adapter never becomes the current one.
    unannounced: Option<Adapter>,
    /// The adapters before the current one of which something may still run.
    unsettled: Vec<AdapterInstanceId>,
    /// What the editor said about the next adapters of an announced Restart before their hosts were
    /// seen. It takes effect when the host of its adapter registers, as of when it was read. At most
    /// one of each kind for each adapter: the next one, and each one after an adapter of which a
    /// Restart is kept here, but none beyond the [`KEPT_AHEAD`] adapters after the current one.
    early: Vec<Early>,
    ending: Option<Ending>,
}

impl Session {
    /// The state right after the request was published.
    pub(super) fn new(id: SessionId, limits: Limits, restarts: Restarts, now: Instant) -> Self {
        Self {
            id,
            stage: Stage::Requested {
                until: now + limits.claim,
            },
            limits,
            restarts,
            refusal: None,
            start_failure: None,
            generation: None,
            decided: RequestNumber(0),
            undecided: None,
            registered: AdapterInstanceId(0),
            skipped: Vec::new(),
            restart_by: None,
            unannounced: None,
            unsettled: Vec::new(),
            early: Vec::new(),
            ending: None,
        }
    }

    /// The current generation. `None` when there is none, or when it has expired and the next
    /// one was not requested yet.
    fn current(&self) -> Option<&Generation> {
        self.generation
            .as_ref()
            .filter(|generation| !generation.is_expired)
    }

    /// The generation whose streams should be watched for their first writer.
    pub(super) fn connecting(&self) -> Option<ExecutionGeneration> {
        let generation = self.current()?;
        let waits = matches!(
            generation.stage,
            GenerationStage::Created {
                connected: false,
                ..
            }
        );
        (self.ending.is_none() && waits).then_some(generation.id)
    }

    /// The generation whose hook may still report, and whether it has not started yet.
    pub(super) fn launching(&self) -> Option<(ExecutionGeneration, bool)> {
        let generation = self.current()?;
        Some((generation.id, generation.stage != GenerationStage::Active))
    }

    /// The replaced adapters to look at until nothing of them runs any more.
    pub(super) fn settling(&self) -> &[AdapterInstanceId] {
        &self.unsettled
    }

    /// By when the adapters before the current one have to be settled, once the next request
    /// waits for that: after this, it is refused. Nothing that settles them may count from another
    /// moment. The owner on Windows ends those adapters by then.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn settle_by(&self) -> Option<Instant> {
        match self.current().map(|current| &current.stage) {
            Some(GenerationStage::Held { until, .. }) => Some(*until),
            _ => None,
        }
    }

    /// Whether the editor said that it ends the adapter that it calls `start` before its host
    /// was seen. It takes effect when the host registers.
    pub(super) fn is_dismissed_early(&self, start: EditorStart) -> bool {
        self.early.iter().any(|early| early.start == start)
    }

    /// Whether the editor has said of this adapter that it ends it, for a Stop or a Restart.
    pub(super) fn is_dismissed(&self, adapter: AdapterInstanceId) -> bool {
        match &self.stage {
            Stage::Attached(current) if current.id == adapter => {
                current.is_replaced || current.is_disconnected
            }
            _ => false,
        }
    }

    /// The number of the request file to read next. There is none while the one before it is
    /// not decided, and none after the end.
    pub(super) fn next_request(&self) -> Option<RequestNumber> {
        let waits = self.undecided.is_none() && !matches!(self.stage, Stage::Finished);
        waits.then(|| RequestNumber(self.decided.0.saturating_add(1)))
    }

    /// Whether the record of the next host is to be read. While a host still waits for the
    /// announcement of its Restart, the one after it would be taken for a stranger, although it
    /// can be the next adapter as soon as that announcement is read.
    pub(super) fn expects_adapter(&self) -> bool {
        self.unannounced.is_none() || self.ending.is_some()
    }

    pub(super) fn handle(&mut self, input: Input, now: Instant) -> Vec<Action> {
        if matches!(self.stage, Stage::Finished) {
            return Vec::new();
        }
        let mut actions = Vec::new();
        match input {
            Input::Claimed => {
                if matches!(self.stage, Stage::Requested { .. }) {
                    self.stage = Stage::Claimed {
                        until: now + self.limits.adapter,
                    };
                    actions.push(Action::Notify(Event::Claimed));
                }
            }
            Input::Refused(message) => {
                if let Stage::Requested { until } = &mut self.stage
                    && self.refusal.is_none()
                {
                    self.refusal = Some(message);
                    *until = (*until).min(now + self.limits.other_window);
                }
            }
            Input::Notice(notice) => self.notice(notice, now, &mut actions),
            Input::StopNoticed { start, after_end } => {
                if let Stage::Attached(adapter) = &mut self.stage
                    && adapter.start == start
                {
                    // Only the first one counts, as for what the Stop was.
                    adapter.is_order_unknown |= !adapter.is_stopped && !after_end;
                    self.stopped(&mut actions);
                }
            }
            Input::AdapterStarted {
                adapter,
                nonce,
                start,
            } => {
                self.registered = self.registered.max(adapter);
                let adapter = Adapter {
                    id: adapter,
                    nonce,
                    start,
                    first: None,
                    is_replaced: false,
                    is_disconnected: false,
                    is_stopped: false,
                    is_order_unknown: false,
                    withheld: false,
                    stopped_by_user: false,
                    failed_to_start: false,
                    disconnect_by: None,
                };
                self.adapter_started(adapter, &mut actions);
            }
            Input::Skipped { adapter } => {
                if !self.skipped.contains(&adapter) && self.skipped.len() < MAX_REQUESTS as usize {
                    self.skipped.push(adapter);
                }
            }
            Input::AdapterFinished { adapter, end } => {
                // An adapter that ended before its Restart was announced is not the next one.
                if self
                    .unannounced
                    .as_ref()
                    .is_some_and(|next| next.id == adapter)
                {
                    self.unannounced = None;
                }
                // The end of an adapter that was replaced before is no news for the session.
                if matches!(&self.stage, Stage::Attached(current) if current.id == adapter) {
                    self.adapter_finished(end, &mut actions);
                }
            }
            Input::Settled { adapter, found } => {
                self.settled(adapter, found, now, &mut actions);
            }
            Input::RequestRead { number, file } => {
                self.request_read(number, file, now, &mut actions);
            }
            Input::PreparationFailed {
                generation,
                message,
            } => {
                if self.is_current(generation) {
                    self.launch_failed(message, now, &mut actions);
                }
            }
            Input::Launched {
                generation,
                nonce,
                pid,
            } => self.launched(generation, nonce, pid, now, &mut actions),
            Input::LaunchFailed {
                generation,
                nonce,
                message,
            } => {
                // Also after the program was allowed to run: the hook may have given up before
                // it saw the permission. What fails because of an announced Restart is no
                // failure; what failed before it already ended the session. The same holds for a
                // Stop in the editor before the program was allowed to run (I-3 of
                // DBG2_1_REVIEW_R1.md).
                if !self.is_replaced()
                    && !self.stopped_on_its_way()
                    && let Some(current) = self.current_with(generation, &nonce)
                    && current.failure.is_none()
                {
                    current.failure = Some(message.clone());
                    self.launch_failed(message, now, &mut actions);
                }
            }
            Input::StreamsConnected { generation } => {
                if self.connecting() == Some(generation)
                    && let Some(current) = &mut self.generation
                    && let GenerationStage::Created { connected, .. } = &mut current.stage
                {
                    *connected = true;
                    self.proceed(&mut actions);
                }
            }
            Input::Guarded { generation, nonce } => {
                if let Some(current) = self.current_with(generation, &nonce)
                    && let GenerationStage::Created { guarded, .. } = &mut current.stage
                {
                    *guarded = true;
                    self.proceed(&mut actions);
                }
            }
            Input::ProgramLost { start, restarts } => {
                // While the adapter ends, it may lose a program that is ended.
                let is_current = self
                    .generation_of(start, restarts)
                    .is_some_and(|generation| self.is_current(generation));
                if is_current && !self.is_adapter_ending() {
                    let reason = "it lost the connection to the program";
                    let end = End::unidentified(EndReason::AdapterFailed(reason.into()));
                    self.end(end, now, &mut actions);
                }
            }
            Input::ExitUnknown { start, restarts } => {
                self.program_ended(start, restarts, None, &mut actions);
            }
            Input::Unguarded { generation, nonce } => {
                if self.current_with(generation, &nonce).is_some() {
                    let reason = "the guard of the program disappeared, so the program was ended";
                    let end = End::unidentified(EndReason::Failed(reason.into()));
                    self.end(end, now, &mut actions);
                }
            }
            Input::End { force } => {
                // A program that had ended by itself before this did not end because of it.
                let kind = self.exited().unwrap_or(EndKind::EndedByCaller);
                self.end(End::new(EndReason::Requested, kind), now, &mut actions);
                if force {
                    self.force(now, &mut actions);
                }
            }
            Input::Failed(message) => {
                let end = End::unidentified(EndReason::Failed(message));
                self.end(end, now, &mut actions);
            }
            Input::Tick => self.tick(now, &mut actions),
        }
        // Whatever came can be what a request waits for, or the time that was left for it.
        self.decide(now, &mut actions);
        actions
    }

    /// The current generation, if it is this one and was requested with this nonce.
    fn current_with(
        &mut self,
        generation: ExecutionGeneration,
        nonce: &Nonce,
    ) -> Option<&mut Generation> {
        self.generation.as_mut().filter(|current| {
            !current.is_expired && current.id == generation && current.nonce == *nonce
        })
    }

    /// Lets the created program run if nothing is missing any more, unless it was denied.
    fn proceed(&mut self, actions: &mut Vec<Action>) {
        if self.ending.is_none()
            && !self.is_stopped()
            && let Some(current) = &mut self.generation
            && !current.is_denied
            && let GenerationStage::Created {
                pid,
                connected: true,
                guarded: true,
                ..
            } = current.stage
        {
            current.stage = GenerationStage::Active;
            actions.push(Action::Proceed {
                generation: current.id,
                nonce: current.nonce.clone(),
            });
            actions.push(Action::Notify(Event::Started {
                generation: current.id,
                pid,
            }));
        }
    }

    fn is_current(&self, generation: ExecutionGeneration) -> bool {
        self.current()
            .is_some_and(|current| current.id == generation)
    }

    fn is_replaced(&self) -> bool {
        matches!(&self.stage, Stage::Attached(adapter) if adapter.is_replaced)
    }

    /// Whether the editor told the current adapter to end, not for a Restart, as far as the owner
    /// has read: none of its programs may run any more.
    fn is_stopped(&self) -> bool {
        matches!(&self.stage, Stage::Attached(adapter) if adapter.is_stopped)
    }

    /// Whether the editor stopped the current adapter while a run of it was on its way, before it
    /// was allowed to run, as the notice tells in its place (I-3 of DBG2_1_REVIEW_R1.md).
    fn stopped_on_its_way(&self) -> bool {
        let withheld = matches!(&self.stage, Stage::Attached(adapter)
            if adapter.is_disconnected && adapter.withheld && !adapter.is_replaced);
        withheld
            && self
                .current()
                .is_none_or(|current| current.stage != GenerationStage::Active)
    }

    /// The editor tells the current adapter to end, not for a Restart. None of its programs is
    /// allowed to run from now on: one that waits for the permission is denied, and a request that
    /// was held for the adapter before it is refused. Whatever was allowed already stays so: a
    /// permission that was published cannot be taken back. What the end means is not decided here.
    fn stopped(&mut self, actions: &mut Vec<Action>) {
        let Stage::Attached(adapter) = &mut self.stage else {
            return;
        };
        if adapter.is_replaced || std::mem::replace(&mut adapter.is_stopped, true) {
            return;
        }
        self.deny(STOPPED, actions);
    }

    /// Tells the hook of the current generation that it gets no run, unless that was told before
    /// or it was allowed to run. A program that is still being created is denied once it is.
    fn deny(&mut self, message: &str, actions: &mut Vec<Action>) {
        let Some(current) = self
            .generation
            .as_mut()
            .filter(|current| !current.is_expired && !current.is_denied)
        else {
            return;
        };
        match &current.stage {
            GenerationStage::Created { .. } => {
                current.is_denied = true;
                actions.push(Action::Deny {
                    generation: current.id,
                    nonce: current.nonce.clone(),
                    message: message.into(),
                });
            }
            // Nobody else will answer it.
            GenerationStage::Held { request, .. } => {
                let refusal = refuse_held(request, message.into());
                current.is_denied = true;
                actions.push(refusal);
            }
            GenerationStage::Prepared { .. } | GenerationStage::Active => {}
        }
    }

    /// Whether the editor told the current adapter to end.
    fn is_adapter_ending(&self) -> bool {
        matches!(&self.stage, Stage::Attached(adapter)
            if adapter.is_replaced || adapter.disconnect_by.is_some())
    }

    /// The generation that the current adapter ran after this many restarts of its own.
    fn generation_of(&self, start: EditorStart, restarts: u32) -> Option<ExecutionGeneration> {
        match &self.stage {
            Stage::Attached(adapter) if adapter.start == start => adapter
                .first
                .map(|first| ExecutionGeneration(first.0.saturating_add(restarts))),
            _ => None,
        }
    }

    /// A new adapter registered. Whether it belongs to the session is decided here.
    fn adapter_started(&mut self, next: Adapter, actions: &mut Vec<Action>) {
        let last = match &self.stage {
            Stage::Requested { .. } | Stage::Claimed { .. } => {
                self.stage = Stage::Attached(next);
                return;
            }
            Stage::Attached(last) | Stage::Between(last) => last,
            Stage::Finished => return,
        };
        // Every number in between was given up, so no host registered with it.
        let follows = next.id > last.id
            && (last.id.0.saturating_add(1)..next.id.0)
                .all(|number| self.skipped.contains(&AdapterInstanceId(number)))
            && next.start > last.start;
        // An adapter that handles Restart itself lives as long as the editor's debug session,
        // so there is no other one. One that is not the next, or that comes while the session
        // ends, is not answered either. The owner still waits for its host when it cleans up.
        if self.restarts == Restarts::WithinAdapter || !follows || self.ending.is_some() {
            return;
        }
        if last.is_replaced {
            self.replace(next, actions);
        } else {
            self.unannounced = Some(next);
        }
    }

    /// Makes `next` the current adapter. What the editor or a host still says about the one
    /// before it changes nothing from here on. What the editor said about `next` before it
    /// was seen takes effect now, in the order it was read and as of then.
    fn replace(&mut self, next: Adapter, actions: &mut Vec<Action>) {
        self.expire(actions);
        self.unannounced = None;
        let start = next.start;
        if let Stage::Attached(last) | Stage::Between(last) =
            std::mem::replace(&mut self.stage, Stage::Attached(next))
        {
            self.unsettled.push(last.id);
        }
        // What is about adapters after `next` stays for them.
        let (now, later) = std::mem::take(&mut self.early)
            .into_iter()
            .filter(|early| early.start >= start)
            .partition::<Vec<_>, _>(|early| early.start == start);
        self.early = later;
        for early in now {
            match early.kind {
                Dismissal::Stop => self.disconnected(true, early.certain, early.at, actions),
                Dismissal::Restart => self.restart_announced(early.at, actions),
            }
        }
    }

    /// Keeps what the editor said about an adapter after the current one until its host is seen.
    /// A repeated notice does not move the time of the first one.
    fn keep(&mut self, start: EditorStart, kind: Dismissal, certain: bool, at: Instant) {
        let known = self
            .early
            .iter()
            .any(|early| early.start == start && early.kind == kind);
        if self.ending.is_none() && !known {
            self.early.push(Early {
                start,
                kind,
                certain,
                at,
            });
        }
    }

    /// The editor ends the current adapter for a Restart, as of `at`. Only the first
    /// announcement counts.
    fn restart_announced(&mut self, at: Instant, actions: &mut Vec<Action>) {
        if self.ending.is_some() {
            return;
        }
        let Stage::Attached(adapter) = &mut self.stage else {
            return;
        };
        if std::mem::replace(&mut adapter.is_replaced, true) {
            return;
        }
        self.restart_by = Some(at + self.limits.restart);
        self.withdraw(actions);
        if let Some(next) = self.unannounced.take() {
            self.replace(next, actions);
        }
    }

    /// The editor tells the current adapter to end, or says that its debug session is over, as
    /// of `at`. The deadline is that of the first of these.
    ///
    /// A Stop is known here in its place among what was read. A run that is on its way then is
    /// withheld: whatever comes of it from now on is that Stop. `certain` tells that the user
    /// stopped it; only the first notice does.
    fn disconnected(
        &mut self,
        is_stop: bool,
        certain: bool,
        at: Instant,
        actions: &mut Vec<Action>,
    ) {
        let disconnect_by = at + self.limits.disconnect;
        let on_its_way = self
            .current()
            .is_some_and(|current| current.stage != GenerationStage::Active);
        // What was known before the Stop decides how the session ends (`outcome`).
        let is_over = self.ending.is_some()
            || self.exited().is_some()
            || (self.current()).is_some_and(|current| current.failure.is_some());
        if let Stage::Attached(adapter) = &mut self.stage {
            if is_stop && !adapter.is_disconnected && !adapter.is_replaced {
                adapter.stopped_by_user = certain;
                if certain && !is_over && !adapter.failed_to_start {
                    actions.push(Action::Notify(Event::StoppedInEditor));
                }
            }
            adapter.is_disconnected |= is_stop;
            if !adapter.is_replaced {
                adapter.disconnect_by.get_or_insert(disconnect_by);
                adapter.withheld |= is_stop && on_its_way;
            }
        }
        if is_stop {
            self.stopped(actions);
        }
    }

    /// The run of an adapter that the editor replaces will neither start nor go on. A request
    /// that waits for an answer is refused, a program that waits for its permission does not
    /// get it, and the run expires, so that its deadlines and failures no longer count.
    ///
    /// Whether its processes are gone is not settled by this: that is asked before the next run
    /// starts.
    fn withdraw(&mut self, actions: &mut Vec<Action>) {
        if let Some(current) = self
            .generation
            .as_mut()
            .filter(|current| !current.is_expired && !current.is_denied)
        {
            match &current.stage {
                GenerationStage::Held { request, .. } => {
                    actions.push(refuse_held(request, RESTARTED.into()));
                }
                GenerationStage::Prepared { .. } | GenerationStage::Created { .. } => {
                    actions.push(Action::Deny {
                        generation: current.id,
                        nonce: current.nonce.clone(),
                        message: RESTARTED.into(),
                    });
                }
                GenerationStage::Active => {}
            }
            current.is_denied = current.stage != GenerationStage::Active;
        }
        self.expire(actions);
    }

    /// A replaced adapter was looked at. The next program may start when none is left of which
    /// something may run.
    fn settled(
        &mut self,
        adapter: AdapterInstanceId,
        found: Settled,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        let Some(index) = self.unsettled.iter().position(|&known| known == adapter) else {
            return;
        };
        match found {
            Settled::Gone => {
                self.unsettled.remove(index);
                if self.unsettled.is_empty()
                    && self.ending.is_none()
                    && let Some(current) = &mut self.generation
                    && !current.is_expired
                    && !current.is_denied
                    && let GenerationStage::Held { request, .. } = &current.stage
                {
                    let request = request.clone();
                    current.stage = GenerationStage::Prepared {
                        until: now + self.limits.launch,
                    };
                    actions.push(Action::Prepare(request));
                }
            }
            Settled::Never(detail) => {
                let message = format!("the run before it is not confirmed to have ended: {detail}");
                self.launch_failed(message, now, actions);
            }
        }
    }

    fn notice(&mut self, notice: EditorNotice, now: Instant, actions: &mut Vec<Action>) {
        let EditorNotice {
            start,
            certain,
            launch_failed: _,
            event,
        } = notice;
        let restarts_itself = self.restarts == Restarts::WithinAdapter;
        let disconnect = now + self.limits.disconnect;
        let adapter = match &mut self.stage {
            Stage::Attached(adapter) if adapter.start == start => adapter,
            // Nothing was started yet: there is no adapter to wait for.
            Stage::Requested { .. } | Stage::Claimed { .. } => {
                return self.adapter_never_came(start, certain, event, now, actions);
            }
            // The next adapter of a Restart, before its host was seen, or one after an adapter whose
            // Restart the editor announced before its host was seen. The editor can already end it
            // while its host is about to register, so that is kept for it, also when the user
            // restarts again and again faster than hosts are seen (DBG1_WB_REVIEW_R2.md 2.4). Only
            // the end of the editor's debug session shows that it will never be seen.
            Stage::Attached(last) | Stage::Between(last)
                if last.is_replaced && is_announced(last.start, &self.early, start) =>
            {
                match event {
                    EditorEvent::Disconnecting => {
                        self.keep(start, Dismissal::Stop, certain, now);
                    }
                    EditorEvent::RestartRequested { .. } => {
                        self.keep(start, Dismissal::Restart, certain, now);
                    }
                    // No program of it can have run before its host is seen.
                    EditorEvent::Exited { .. } => {}
                    EditorEvent::Ended | EditorEvent::StartFailed { .. } => {
                        self.adapter_never_came(start, certain, event, now, actions);
                    }
                }
                return;
            }
            // About an adapter that was replaced or never became the current one, or a number
            // that no next adapter has.
            _ => return,
        };
        match event {
            EditorEvent::StartFailed { message } => {
                // The end of the adapter tells more. It has to end now.
                adapter.disconnect_by.get_or_insert(disconnect);
                adapter.failed_to_start |= !adapter.is_disconnected;
                self.start_failure = Some(message).filter(|message| !message.is_empty());
            }
            EditorEvent::RestartRequested { .. } if !restarts_itself => {
                self.restart_announced(now, actions);
            }
            EditorEvent::RestartRequested { restarts } => {
                // The hook's request is the confirmation. It may already have arrived.
                let expected = self.generation_of(start, restarts);
                let arrived = expected.is_some_and(|expected| {
                    self.current().is_some_and(|current| current.id >= expected)
                });
                if !arrived && self.ending.is_none() {
                    self.restart_by = Some(now + self.limits.restart);
                    // The user went on after the end of that run, so it is not how the session ends.
                    if let Some(current) = &mut self.generation {
                        current.exit_code = None;
                    }
                }
            }
            EditorEvent::Exited {
                restarts,
                exit_code,
            } => self.program_ended(start, restarts, Some((exit_code, certain)), actions),
            EditorEvent::Disconnecting | EditorEvent::Ended => {
                // This can follow a Stop, the end of the program, and the failure of the
                // adapter. What it was is decided when the adapter has ended. For a Restart,
                // the deadline of the Restart applies.
                let is_stop = event == EditorEvent::Disconnecting;
                self.disconnected(is_stop, certain, now, actions);
            }
        }
    }

    /// The editor says that the program ended that its adapter `start` ran after `restarts` restarts
    /// of its own. With its exit code and whether that is certain, or `None` if it is not known.
    fn program_ended(
        &mut self,
        start: EditorStart,
        restarts: u32,
        exit_code: Option<(i64, bool)>,
        actions: &mut Vec<Action>,
    ) {
        // The end of a program that is replaced is part of the Restart.
        if self.is_replaced() {
            return;
        }
        // A program that is ended by the debugger reports the signal that did it.
        let stopped = self.ending.is_some() || self.is_adapter_ending();
        let Some(generation) = self.generation_of(start, restarts) else {
            return;
        };
        let Some(current) = self.generation.as_mut().filter(|current| {
            !current.is_expired
                && current.id == generation
                && current.stage == GenerationStage::Active
        }) else {
            return;
        };
        actions.push(Action::Notify(match exit_code {
            _ if stopped => Event::Stopped { generation },
            Some((exit_code, certain)) => {
                if certain {
                    current.exit_code = Some(exit_code);
                }
                Event::Exited {
                    generation,
                    exit_code,
                }
            }
            None => Event::ExitUnknown { generation },
        }));
    }

    /// The editor says that its debug session is over or that it ends an adapter, but the host
    /// of that adapter never came.
    fn adapter_never_came(
        &mut self,
        start: EditorStart,
        certain: bool,
        event: EditorEvent,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        // Whether the editor told that adapter to end before this, and whether that was certainly
        // a Stop.
        let told = self
            .early
            .iter()
            .find(|early| early.start == start && early.kind == Dismissal::Stop)
            .map(|early| early.certain);
        let (message, stopped) = match event {
            EditorEvent::StartFailed { message } => {
                (Some(message).filter(|text| !text.is_empty()), told)
            }
            EditorEvent::Disconnecting => (None, Some(told.unwrap_or(certain))),
            EditorEvent::Ended => (None, Some(told.unwrap_or(false))),
            EditorEvent::RestartRequested { .. } | EditorEvent::Exited { .. } => return,
        };
        let kind = match stopped {
            None => EndKind::StartFailed,
            Some(true) => EndKind::StoppedInEditor,
            Some(false) => EndKind::Unidentified,
        };
        if kind == EndKind::StoppedInEditor && self.ending.is_none() {
            actions.push(Action::Notify(Event::StoppedInEditor));
        }
        let end = End::new(EndReason::AdapterNotStarted(message), kind);
        self.end(end, now, actions);
    }

    /// How the program of the current run certainly ended by itself, if it did.
    fn exited(&self) -> Option<EndKind> {
        match self.current()?.exit_code? {
            0 => Some(EndKind::Finished),
            exit_code => Some(EndKind::RuntimeError { exit_code }),
        }
    }

    /// The end of the current adapter was a Stop of the user, if that is certain.
    fn stopped_by_user(&self) -> EndKind {
        match &self.stage {
            Stage::Attached(adapter) if adapter.stopped_by_user => EndKind::StoppedInEditor,
            _ => EndKind::Unidentified,
        }
    }

    /// A program could not be started. What fails after the editor told the adapter to end can be
    /// a consequence of that, so then it is no evidence of a failure. Nor is what may have failed
    /// after it, but then it is not known to be a Stop either.
    fn not_started(&self) -> EndKind {
        match &self.stage {
            Stage::Attached(adapter) if adapter.failed_to_start => EndKind::StartFailed,
            Stage::Attached(adapter) if adapter.is_disconnected => self.stopped_by_user(),
            Stage::Attached(adapter) if adapter.is_order_unknown => EndKind::Unidentified,
            _ => EndKind::StartFailed,
        }
    }

    fn launch_failed(&mut self, message: String, now: Instant, actions: &mut Vec<Action>) {
        let end = End::new(EndReason::LaunchFailed(message), self.not_started());
        self.end(end, now, actions);
    }

    fn request_read(
        &mut self,
        number: RequestNumber,
        file: RequestFile,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        if self.next_request() != Some(number) {
            return;
        }
        let request = match file {
            RequestFile::Request(request) => request,
            RequestFile::Malformed(detail) => {
                let message = format!("the request cannot be read: {detail}");
                return self.refuse(number, None, message, now, actions);
            }
        };
        match self.verdict(number, &request) {
            Verdict::Accept => self.accept(request, now, actions),
            Verdict::Refuse(message) => self.refuse(number, Some(request), message, now, actions),
            Verdict::Stopped => self.refuse_stopped(number, request, actions),
            Verdict::Wait(_) => {
                let until = now + self.limits.decide;
                self.undecided = Some(Undecided {
                    number,
                    request,
                    read_at: now,
                    until: self.restart_by.map_or(until, |by| by.min(until)),
                });
            }
        }
    }

    /// Decides about the request that was read before, if that is possible by now. What it waited
    /// for does not help any more once its time is over.
    fn decide(&mut self, now: Instant, actions: &mut Vec<Action>) {
        let Some(undecided) = self.undecided.take() else {
            return;
        };
        let Undecided {
            number,
            request,
            read_at,
            until,
        } = undecided;
        let is_late = now >= until;
        let message = match self.verdict(number, &request) {
            Verdict::Stopped => return self.refuse_stopped(number, request, actions),
            Verdict::Wait(_) if !is_late => {
                self.undecided = Some(Undecided {
                    number,
                    request,
                    read_at,
                    until,
                });
                return;
            }
            Verdict::Accept if !is_late => return self.accept(request, read_at, actions),
            Verdict::Wait(missing) => format!("{missing} in time"),
            Verdict::Accept => "the debug adapter was not known in time".into(),
            Verdict::Refuse(message) => message,
        };
        self.refuse(number, Some(request), message, now, actions);
    }

    /// Only the current adapter gets a run. This looks at nothing but the request and what is
    /// known by now, so it does not matter in which order that became known.
    fn verdict(&self, number: RequestNumber, request: &GenerationRequest) -> Verdict {
        let refuse = |message: &str| Verdict::Refuse(message.into());
        if self.ending.is_some() {
            return refuse("the debug session is ending");
        }
        if number.0 > MAX_REQUESTS {
            return refuse("the program was restarted too often");
        }
        if request.session != self.id {
            return refuse("the request belongs to another debug session");
        }
        if request.generation.0 != number.0 {
            return refuse("the request asks for another run than its file");
        }
        let current = match &self.stage {
            Stage::Attached(adapter) | Stage::Between(adapter) => Some(adapter),
            Stage::Requested { .. } | Stage::Claimed { .. } | Stage::Finished => None,
        };
        let is_replaceable = self.restarts == Restarts::NewAdapter;
        let is_same = |adapter: &&Adapter| adapter.id == request.adapter;
        if let Some(adapter) = current
            .filter(is_same)
            .or(self.unannounced.as_ref().filter(is_same))
            && adapter.nonce != request.adapter_nonce
        {
            return refuse("the request does not have the key of its debug adapter");
        }
        match current {
            Some(adapter) if adapter.id == request.adapter => {
                if adapter.is_replaced {
                    // The editor already ends it, so its program would not run either. The
                    // deadline of the Restart stays: the next adapter has to come.
                    refuse(RESTARTED)
                } else if adapter.is_stopped {
                    Verdict::Stopped
                } else if is_replaceable && adapter.first.is_some() {
                    refuse("the next run needs another debug adapter")
                } else {
                    Verdict::Accept
                }
            }
            // It was replaced meanwhile.
            Some(adapter) if is_replaceable && request.adapter < adapter.id => refuse(RESTARTED),
            _ if self.unannounced.as_ref().is_some_and(|next| is_same(&next)) => {
                Verdict::Wait("the restart was not announced")
            }
            // Its host wrote its own record first, so that will be seen if there is one.
            _ if request.adapter > self.registered && (current.is_none() || is_replaceable) => {
                Verdict::Wait("the debug adapter did not register")
            }
            _ => refuse("the request does not come from the current debug adapter"),
        }
    }

    /// The request of the current adapter gets its run. Its deadlines count from when it was
    /// read.
    fn accept(&mut self, request: GenerationRequest, read_at: Instant, actions: &mut Vec<Action>) {
        self.decided = RequestNumber(request.generation.0);
        if let Stage::Attached(adapter) = &mut self.stage {
            adapter.first.get_or_insert(request.generation);
        }
        self.expire(actions);
        self.restart_by = None;
        let stage = if self.unsettled.is_empty() {
            actions.push(Action::Prepare(request.clone()));
            GenerationStage::Prepared {
                until: read_at + self.limits.launch,
            }
        } else {
            GenerationStage::Held {
                request: request.clone(),
                until: read_at + self.limits.settle,
            }
        };
        self.generation = Some(Generation {
            id: request.generation,
            nonce: request.nonce,
            stage,
            failure: None,
            exit_code: None,
            is_expired: false,
            is_denied: false,
        });
    }

    /// This request gets no run, and no later one gets its number. `request` is `None` when
    /// nothing tells whom to answer. What the current adapter runs, and its deadlines, stay as
    /// they are.
    ///
    /// The runs of an adapter that handles Restart itself are counted, so there the session
    /// cannot go on without this one.
    fn refuse(
        &mut self,
        number: RequestNumber,
        request: Option<GenerationRequest>,
        message: String,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        self.decided = number;
        let end = if number.0 > MAX_REQUESTS {
            End::new(EndReason::LaunchFailed(message.clone()), self.not_started())
        } else {
            End::unidentified(EndReason::Failed(format!(
                "request {number} for a run of the program was refused: {message}"
            )))
        };
        if let Some(request) = request {
            actions.push(Action::Refuse {
                number,
                request,
                message,
            });
        }
        if number.0 > MAX_REQUESTS || self.restarts == Restarts::WithinAdapter {
            self.end(end, now, actions);
        }
    }

    /// The current adapter is being stopped, so this request of it gets no run, and no later one
    /// gets its number. That is no failure: the session ends with the adapter. A Restart of the
    /// adapter came with this request, so it is not waited for any more.
    fn refuse_stopped(
        &mut self,
        number: RequestNumber,
        request: GenerationRequest,
        actions: &mut Vec<Action>,
    ) {
        self.decided = number;
        self.restart_by = None;
        if let Stage::Attached(adapter) = &mut self.stage {
            adapter.withheld = true;
        }
        actions.push(Action::Refuse {
            number,
            request,
            message: STOPPED.into(),
        });
    }

    /// The session ends, so the request that still waits gets no run.
    fn refuse_undecided(&mut self, reason: &EndReason, actions: &mut Vec<Action>) {
        if let Some(Undecided {
            number, request, ..
        }) = self.undecided.take()
        {
            self.decided = number;
            actions.push(Action::Refuse {
                number,
                request,
                message: reason.to_string(),
            });
        }
    }

    fn launched(
        &mut self,
        generation: ExecutionGeneration,
        nonce: Nonce,
        pid: i32,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        let denial = match (self.ending.is_some(), self.is_stopped()) {
            (true, _) => Some("the debug session is ending"),
            (false, true) => Some(STOPPED),
            (false, false) => None,
        };
        let Some(current) = self
            .current_with(generation, &nonce)
            .filter(|current| matches!(current.stage, GenerationStage::Prepared { .. }))
        else {
            return;
        };
        current.stage = GenerationStage::Created {
            pid,
            since: now,
            connected: false,
            guarded: false,
        };
        if let Some(message) = denial {
            self.deny(message, actions);
        }
    }

    fn adapter_finished(&mut self, end: Option<AdapterEnd>, actions: &mut Vec<Action>) {
        // The editor announced the end of this adapter together with the next one, so it tells
        // nothing about the session. An end that was decided before stays decided.
        if self.is_replaced() && self.ending.is_none() {
            self.expire(actions);
            if let Stage::Attached(last) = std::mem::replace(&mut self.stage, Stage::Finished) {
                self.stage = Stage::Between(last);
            }
            return;
        }
        let end = self.ended(end);
        self.finish(end, actions);
    }

    /// Why the session ended, now that its adapter did or that nobody waits for it any more.
    /// What ended it first stays the reason.
    fn ended(&self, end: Option<AdapterEnd>) -> End {
        const OWNER_GONE: Option<AdapterEnd> = Some(AdapterEnd::Stopped {
            cause: StopCause::OwnerGone,
        });

        match &self.ending {
            Some(ending) if ending.end.reason != EndReason::Finished => ending.end.clone(),
            // The host tells that the owner lock was released, not why. This session did that
            // to end the adapter, so nothing was lost. Whatever else went wrong still counts.
            Some(ending) if ending.force_at.is_none() && end == OWNER_GONE => {
                self.outcome(STOPPED_ON_REQUEST)
            }
            _ => self.outcome(end),
        }
    }

    /// Why the session ended, when nobody has decided that before its adapter ended.
    ///
    /// That the editor disconnected proves nothing: it does so after a Stop, after the end of
    /// the program, and after every failure. The program must have run, and the adapter must
    /// have ended in order.
    fn outcome(&self, end: Option<AdapterEnd>) -> End {
        let generation = self.current();
        if let Some(message) = generation.and_then(|current| current.failure.clone()) {
            return End::new(EndReason::LaunchFailed(message), self.not_started());
        }
        let adapter_failed = |detail: String| End::unidentified(EndReason::AdapterFailed(detail));
        let mut editor_gone = false;
        match end {
            None => return End::unidentified(EndReason::HostLost),
            Some(AdapterEnd::NotStarted { message }) => {
                let reason = EndReason::AdapterNotStarted(Some(message));
                return End::new(reason, self.not_started());
            }
            Some(AdapterEnd::Signalled { signal }) => {
                return adapter_failed(format!("it ended unexpectedly (signal {signal})"));
            }
            Some(AdapterEnd::Exited { code }) if code != 0 => {
                return adapter_failed(format!("it ended unexpectedly (exit code {code})"));
            }
            Some(AdapterEnd::Unwatched { message }) => {
                return adapter_failed(format!("it could not be watched: {message}"));
            }
            Some(AdapterEnd::Stopped {
                cause: StopCause::OwnerGone,
            }) => {
                let reason = EndReason::Failed("the session lost its lock".into());
                return End::unidentified(reason);
            }
            Some(AdapterEnd::Stopped {
                cause: StopCause::EditorGone,
            }) => editor_gone = true,
            Some(AdapterEnd::Stopped {
                cause: StopCause::Asked,
            })
            | Some(AdapterEnd::Exited { .. }) => {}
        }
        let runs = generation.is_some_and(|current| current.stage == GenerationStage::Active);
        if !runs {
            // An earlier run was to be followed by one that nobody asked for.
            let not_asked_for = generation.is_none() && self.generation.is_some();
            let failed = matches!(&self.stage, Stage::Attached(adapter) if adapter.failed_to_start);
            let kind = if failed {
                EndKind::StartFailed
            } else {
                self.stopped_by_user()
            };
            // The user stopped it in the editor while the run was on its way, and nothing failed
            // before that (I-3 of DBG2_1_REVIEW_R1.md). A Stop before any run was asked for cannot
            // be told from a debug adapter that failed before it asked, so the reason stays a
            // failure there. The kind needs the editor to be certain.
            if self.stopped_on_its_way() && self.start_failure.is_none() {
                return End::new(EndReason::Finished, kind);
            }
            if not_asked_for {
                return End::unidentified(EndReason::RestartNotConfirmed);
            }
            let message = self
                .start_failure
                .clone()
                .unwrap_or_else(|| "the debug session ended before the program ran".into());
            return End::new(EndReason::LaunchFailed(message), kind);
        }
        if self.restart_by.is_some() {
            return End::unidentified(EndReason::RestartNotConfirmed);
        }
        let reason = if editor_gone && !self.is_adapter_ending() {
            EndReason::EditorGone
        } else {
            EndReason::Finished
        };
        let kind = self.exited().unwrap_or_else(|| self.stopped_by_user());
        End::new(reason, kind)
    }

    /// Starts to end the session. The first reason is kept.
    fn end(&mut self, end: End, now: Instant, actions: &mut Vec<Action>) {
        // No later adapter becomes the current one, so nothing kept for it matters.
        self.early.clear();
        if self.ending.is_some() {
            return;
        }
        self.restart_by = None;
        actions.push(Action::AskEditorToStop);
        self.deny(&end.reason.to_string(), actions);
        self.refuse_undecided(&end.reason, actions);
        if matches!(self.stage, Stage::Attached(_)) {
            self.ending = Some(Ending {
                end,
                force_at: Some(now + self.limits.stop),
                report_by: None,
            });
            actions.push(Action::Notify(Event::Stopping));
        } else {
            // No adapter exists, also while one is being replaced. A host that starts later
            // finds the owner lock released.
            self.finish(end, actions);
        }
    }

    fn force(&mut self, now: Instant, actions: &mut Vec<Action>) {
        let report_by = now + self.limits.report;
        if let Some(ending) = &mut self.ending
            && ending.force_at.take().is_some()
        {
            ending.report_by = Some(report_by);
            actions.push(Action::Notify(Event::Forcing));
            actions.push(Action::ReleaseOwnership);
        }
    }

    fn finish(&mut self, end: End, actions: &mut Vec<Action>) {
        self.early.clear();
        self.refuse_undecided(&end.reason, actions);
        self.expire(actions);
        self.stage = Stage::Finished;
        actions.push(Action::ReleaseOwnership);
        actions.push(Action::Finish(end));
    }

    fn expire(&mut self, actions: &mut Vec<Action>) {
        if let Some(generation) = &mut self.generation
            && !std::mem::replace(&mut generation.is_expired, true)
        {
            actions.push(Action::Expire(generation.id));
            actions.push(Action::Notify(Event::Expired {
                generation: generation.id,
            }));
        }
    }

    fn tick(&mut self, now: Instant, actions: &mut Vec<Action>) {
        let passed = |deadline: Option<Instant>| deadline.is_some_and(|deadline| now >= deadline);
        if let Some(ending) = &self.ending {
            if passed(ending.report_by) {
                let end = self.ended(STOPPED_ON_REQUEST);
                self.finish(end, actions);
            } else if passed(ending.force_at) {
                self.force(now, actions);
            }
            return;
        }
        match &self.stage {
            Stage::Requested { until } if passed(Some(*until)) => {
                let reason = match self.refusal.take() {
                    Some(message) => EndReason::Rejected(message),
                    None => EndReason::NotClaimed,
                };
                return self.end(End::new(reason, EndKind::StartFailed), now, actions);
            }
            Stage::Claimed { until } if passed(Some(*until)) => {
                // Nothing is known to have ended it, but it did not start in time.
                let end = End::new(EndReason::AdapterNotStarted(None), EndKind::StartFailed);
                return self.end(end, now, actions);
            }
            _ => {}
        }
        let disconnect_by = match &self.stage {
            Stage::Attached(adapter) if !adapter.is_replaced => adapter.disconnect_by,
            _ => None,
        };
        if passed(disconnect_by) {
            // The editor gave up on the adapter; only the host can still end it.
            let end = self.outcome(STOPPED_ON_REQUEST);
            self.end(end, now, actions);
            return self.force(now, actions);
        }
        if passed(self.restart_by) {
            let end = End::unidentified(EndReason::RestartNotConfirmed);
            return self.end(end, now, actions);
        }
        // Its run gets no permission any more, and the deadline of the disconnection applies.
        if self.is_stopped() {
            return;
        }
        let reason = match self.current().map(|current| &current.stage) {
            Some(GenerationStage::Held { until, .. }) if passed(Some(*until)) => {
                "the run before it has not ended"
            }
            Some(GenerationStage::Prepared { until }) if passed(Some(*until)) => {
                "the debugger did not create the program in time"
            }
            Some(GenerationStage::Created {
                since, connected, ..
            }) if !connected && now >= *since + self.limits.connect => {
                "its output could not be connected"
            }
            Some(GenerationStage::Created { since, .. }) if now >= *since + self.limits.guard => {
                "it could not be guarded"
            }
            _ => return,
        };
        self.launch_failed(reason.into(), now, actions);
    }
}

/// Whether the editor can have started the adapter that it calls `start` after `last`, whose
/// Restart was announced: it is the next one, or the one after an adapter of which a Restart was
/// kept. The editor starts an adapter only after it announced the Restart of the one before.
fn is_announced(last: EditorStart, early: &[Early], start: EditorStart) -> bool {
    let follows = |before: EditorStart| start.0 == before.0.saturating_add(1);
    start > last
        && start.0 - last.0 <= KEPT_AHEAD
        && (follows(last)
            || early
                .iter()
                .any(|early| early.kind == Dismissal::Restart && follows(early.start)))
}

/// The answer to a request that was accepted, but waited for the adapter before its own.
fn refuse_held(request: &GenerationRequest, message: String) -> Action {
    Action::Refuse {
        number: RequestNumber(request.generation.0),
        request: request.clone(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the editor calls the first adapter.
    const START: EditorStart = EditorStart(1);

    fn notice(event: EditorEvent) -> Input {
        about(START.0, event)
    }

    /// A notice about the adapter that the editor calls this.
    fn about(start: u32, event: EditorEvent) -> Input {
        Input::Notice(EditorNotice {
            start: EditorStart(start),
            certain: false,
            launch_failed: false,
            event,
        })
    }

    /// The owner read `request` in the file of the run that it asks for.
    fn asks(request: GenerationRequest) -> Input {
        Input::RequestRead {
            number: RequestNumber(request.generation.0),
            file: RequestFile::Request(request),
        }
    }

    struct Driver {
        session: Session,
        now: Instant,
        /// The current adapter. These tests let the editor count like the hosts.
        id: AdapterInstanceId,
        adapter: Nonce,
    }

    impl Driver {
        fn new() -> Self {
            Self::with(Restarts::WithinAdapter)
        }

        fn with(restarts: Restarts) -> Self {
            let now = Instant::now();
            let id = SessionId::random().unwrap();
            Self {
                session: Session::new(id, Limits::default(), restarts, now),
                now,
                id: AdapterInstanceId(1),
                adapter: Nonce::random().unwrap(),
            }
        }

        fn send(&mut self, input: Input) -> Vec<Action> {
            self.session.handle(input, self.now)
        }

        fn wait(&mut self, duration: Duration) -> Vec<Action> {
            self.now += duration;
            self.send(Input::Tick)
        }

        fn attach(&mut self) {
            self.send(Input::Claimed);
            let nonce = self.adapter.clone();
            self.send(Input::AdapterStarted {
                adapter: AdapterInstanceId(1),
                nonce,
                start: START,
            });
        }

        fn request(&self, generation: u32) -> GenerationRequest {
            GenerationRequest {
                session: self.session.id.clone(),
                adapter: self.id,
                adapter_nonce: self.adapter.clone(),
                generation: ExecutionGeneration(generation),
                nonce: Nonce::random().unwrap(),
            }
        }

        /// Takes a generation from its request to a running program.
        fn run(&mut self, generation: u32) -> GenerationRequest {
            let request = self.request(generation);
            let actions = self.send(asks(request.clone()));
            assert_eq!(actions.last(), Some(&Action::Prepare(request.clone())));
            assert!(self.launch(&request).is_empty());
            assert!(self.guard(&request).is_empty());
            let actions = self.send(Input::StreamsConnected {
                generation: request.generation,
            });
            assert!(matches!(actions[0], Action::Proceed { .. }));
            request
        }

        fn guard(&mut self, request: &GenerationRequest) -> Vec<Action> {
            self.send(Input::Guarded {
                generation: request.generation,
                nonce: request.nonce.clone(),
            })
        }

        fn fail(&mut self, request: &GenerationRequest, message: &str) -> Vec<Action> {
            self.send(Input::LaunchFailed {
                generation: request.generation,
                nonce: request.nonce.clone(),
                message: message.into(),
            })
        }

        fn launch(&mut self, request: &GenerationRequest) -> Vec<Action> {
            self.send(Input::Launched {
                generation: request.generation,
                nonce: request.nonce.clone(),
                pid: 100,
            })
        }

        fn finish(&mut self, end: Option<AdapterEnd>) -> Vec<Action> {
            self.send(Input::AdapterFinished {
                adapter: AdapterInstanceId(1),
                end,
            })
        }
    }

    /// `lldb-dap` after a Stop or after the end of the program.
    const IN_ORDER: Option<AdapterEnd> = Some(AdapterEnd::Exited { code: 0 });
    const CRASHED: Option<AdapterEnd> = Some(AdapterEnd::Signalled { signal: 9 });

    fn stopped(cause: StopCause) -> Option<AdapterEnd> {
        Some(AdapterEnd::Stopped { cause })
    }

    fn reason(actions: &[Action]) -> Option<&EndReason> {
        actions.iter().find_map(|action| match action {
            Action::Finish(end) => Some(&end.reason),
            _ => None,
        })
    }

    const LAST: ExecutionGeneration = ExecutionGeneration(2);

    #[test]
    fn a_run_is_started_only_when_its_streams_are_connected_and_it_is_guarded() {
        let mut driver = Driver::new();
        assert_eq!(
            driver.send(Input::Claimed),
            [Action::Notify(Event::Claimed)]
        );
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        // Streams alone prove nothing: the program has to exist first.
        let connected = Input::StreamsConnected {
            generation: request.generation,
        };
        assert!(driver.send(connected.clone()).is_empty());
        assert_eq!(driver.session.connecting(), None);
        assert!(driver.launch(&request).is_empty());
        assert_eq!(driver.session.connecting(), Some(request.generation));
        assert!(driver.send(connected).is_empty(), "nobody guards it yet");
        let mut other = request.clone();
        other.nonce = Nonce::random().unwrap();
        assert!(driver.guard(&other).is_empty(), "not the guard of this run");
        assert_eq!(
            driver.guard(&request),
            [
                Action::Proceed {
                    generation: request.generation,
                    nonce: request.nonce
                },
                Action::Notify(Event::Started {
                    generation: request.generation,
                    pid: 100
                }),
            ]
        );
        driver.send(notice(EditorEvent::Disconnecting));
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&EndReason::Finished));
    }

    #[test]
    fn restart_keeps_the_adapter_and_expires_the_old_generation_first() {
        let mut driver = Driver::new();
        driver.attach();
        let first = driver.run(1);
        assert!(
            driver
                .send(notice(EditorEvent::RestartRequested { restarts: 1 }))
                .is_empty()
        );
        let second = driver.request(2);
        assert_eq!(
            driver.send(asks(second.clone())),
            [
                Action::Expire(first.generation),
                Action::Notify(Event::Expired {
                    generation: first.generation
                }),
                Action::Prepare(second.clone()),
            ]
        );
        // Late notices of the first run change nothing.
        assert!(driver.launch(&first).is_empty());
        assert!(
            driver
                .send(Input::LaunchFailed {
                    generation: first.generation,
                    nonce: first.nonce.clone(),
                    message: "late".into()
                })
                .is_empty()
        );
        assert!(
            driver
                .send(notice(EditorEvent::Exited {
                    restarts: 0,
                    exit_code: 9
                }))
                .is_empty()
        );
        // An answer with the new number but the old nonce is not the new run either.
        assert!(
            driver
                .send(Input::Launched {
                    generation: second.generation,
                    nonce: first.nonce,
                    pid: 1
                })
                .is_empty()
        );
        assert!(driver.launch(&second).is_empty());
        assert_eq!(driver.session.connecting(), Some(LAST));
        assert!(driver.guard(&second).is_empty());
        driver.send(Input::StreamsConnected { generation: LAST });
        assert_eq!(
            driver.send(notice(EditorEvent::Exited {
                restarts: 1,
                exit_code: 0
            })),
            [Action::Notify(Event::Exited {
                generation: LAST,
                exit_code: 0
            })]
        );
        // The restart was confirmed, so its deadline is gone.
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
    }

    #[test]
    fn a_restart_without_a_new_generation_ends_the_session() {
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(notice(EditorEvent::RestartRequested { restarts: 1 }));
        assert!(driver.wait(Duration::from_secs(19)).is_empty());
        let actions = driver.wait(Duration::from_secs(1));
        assert_eq!(actions[0], Action::AskEditorToStop);
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    #[test]
    fn a_restart_notice_that_arrives_after_its_generation_sets_no_deadline() {
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.run(2);
        driver.send(notice(EditorEvent::RestartRequested { restarts: 1 }));
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
    }

    /// The runs of this adapter are counted, so a request that gets none ends the session, with
    /// the reason. It ends like any other: through the editor, and then without it.
    #[test]
    fn a_request_that_cannot_be_right_ends_a_session_whose_runs_are_counted() {
        let change = |change: fn(&mut GenerationRequest)| {
            move |driver: &Driver| {
                let mut request = driver.request(2);
                change(&mut request);
                RequestFile::Request(request)
            }
        };
        type Make = Box<dyn Fn(&Driver) -> RequestFile>;
        let files: [(Make, &str); 6] = [
            (
                Box::new(change(|request| {
                    request.adapter_nonce = Nonce::random().unwrap();
                })),
                "does not have the key of its debug adapter",
            ),
            (
                Box::new(change(|request| request.adapter.0 = 2)),
                "does not come from the current debug adapter",
            ),
            (
                Box::new(change(|request| request.adapter.0 = 0)),
                "does not come from the current debug adapter",
            ),
            (
                Box::new(change(|request| request.generation.0 = 9)),
                "asks for another run than its file",
            ),
            (
                Box::new(change(|request| {
                    request.session = SessionId::random().unwrap();
                })),
                "belongs to another debug session",
            ),
            (
                Box::new(|_| RequestFile::Malformed("half a file".into())),
                "cannot be read: half a file",
            ),
        ];
        for (file, expected) in files {
            let mut driver = Driver::new();
            driver.attach();
            driver.run(1);
            let file = file(&driver);
            let number = RequestNumber(2);
            let actions = driver.send(Input::RequestRead {
                number,
                file: file.clone(),
            });
            // Whoever wrote it is told under the number of the file, if it says who that is.
            let answers = actions
                .iter()
                .filter_map(|action| match action {
                    Action::Refuse {
                        number, request, ..
                    } => Some((*number, RequestFile::Request(request.clone()))),
                    _ => None,
                })
                .collect::<Vec<_>>();
            match &file {
                RequestFile::Request(_) => assert_eq!(answers, [(number, file)]),
                RequestFile::Malformed(_) => assert!(answers.is_empty()),
            }
            assert!(actions.contains(&Action::AskEditorToStop), "{actions:?}");
            assert!(!starts_something(&actions), "{actions:?}");
            // The number is used up, so nothing is read twice.
            assert_eq!(driver.session.next_request(), Some(RequestNumber(3)));
            assert!(
                driver
                    .wait(Duration::from_secs(5))
                    .contains(&Action::ReleaseOwnership)
            );
            match reason(&driver.finish(IN_ORDER)) {
                Some(EndReason::Failed(message)) => {
                    assert!(message.contains("request 2"), "{message}");
                    assert!(message.contains(expected), "{message}");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(driver.session.next_request(), None, "it is over");
        }
    }

    #[test]
    fn a_session_decides_a_limited_number_of_requests() {
        for restarts in [Restarts::WithinAdapter, Restarts::NewAdapter] {
            let mut driver = Driver::with(restarts);
            driver.attach();
            driver.run(1);
            driver.session.decided = RequestNumber(1000);
            let (request, actions) = driver.ask(1001);
            assert!(refuses(&actions, &request), "{actions:?}");
            assert_eq!(
                reason(&driver.finish(IN_ORDER)),
                Some(&EndReason::LaunchFailed(
                    "the program was restarted too often".into()
                ))
            );
        }
    }

    #[test]
    fn another_adapter_does_not_replace_the_current_one() {
        let mut driver = Driver::new();
        driver.attach();
        driver.send(Input::AdapterStarted {
            adapter: AdapterInstanceId(2),
            nonce: Nonce::random().unwrap(),
            start: EditorStart(2),
        });
        assert!(
            driver
                .send(Input::AdapterFinished {
                    adapter: AdapterInstanceId(2),
                    end: IN_ORDER
                })
                .is_empty()
        );
        driver.run(1);
    }

    #[test]
    fn an_unanswered_request_ends_without_waiting_for_an_adapter() {
        let mut driver = Driver::new();
        assert!(driver.wait(Duration::from_secs(14)).is_empty());
        let actions = driver.wait(Duration::from_secs(1));
        assert_eq!(actions[0], Action::AskEditorToStop);
        assert!(actions.contains(&Action::ReleaseOwnership));
        assert_eq!(reason(&actions), Some(&EndReason::NotClaimed));
        assert!(driver.send(Input::Claimed).is_empty());

        let mut driver = Driver::new();
        driver.send(Input::Claimed);
        assert_eq!(
            reason(&driver.wait(Duration::from_secs(30))),
            Some(&EndReason::AdapterNotStarted(None))
        );
    }

    #[test]
    fn a_refusal_still_lets_another_window_claim_for_a_moment() {
        let mut driver = Driver::new();
        driver.send(Input::Refused("no atc".into()));
        driver.send(Input::Refused("second".into()));
        assert_eq!(
            reason(&driver.wait(Duration::from_secs(2))),
            Some(&EndReason::Rejected("no atc".into()))
        );

        let mut driver = Driver::new();
        driver.send(Input::Refused("no atc".into()));
        driver.attach();
        assert!(driver.wait(Duration::from_secs(10)).is_empty());
        driver.run(1);
    }

    #[test]
    fn ending_asks_the_editor_first_and_then_works_without_it() {
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        assert_eq!(
            driver.send(Input::End { force: false }),
            [Action::AskEditorToStop, Action::Notify(Event::Stopping)]
        );
        assert!(driver.send(Input::End { force: false }).is_empty());
        assert!(driver.wait(Duration::from_secs(4)).is_empty());
        assert_eq!(
            driver.wait(Duration::from_secs(1)),
            [Action::Notify(Event::Forcing), Action::ReleaseOwnership]
        );
        // Forcing again has no further effect; a missing report ends the wait.
        assert!(driver.send(Input::End { force: true }).is_empty());
        assert!(driver.wait(Duration::from_secs(14)).is_empty());
        assert_eq!(
            reason(&driver.wait(Duration::from_secs(1))),
            Some(&EndReason::Requested)
        );

        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        assert!(
            driver
                .send(Input::End { force: true })
                .contains(&Action::ReleaseOwnership)
        );
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::Requested)
        );
    }

    #[test]
    fn an_editor_whose_adapter_does_not_end_is_not_waited_for() {
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(notice(EditorEvent::Disconnecting));
        driver.send(notice(EditorEvent::Ended));
        assert!(driver.wait(Duration::from_secs(9)).is_empty());
        let actions = driver.wait(Duration::from_secs(1));
        assert!(actions.contains(&Action::ReleaseOwnership));
        // What a host answers when the owner lock is released.
        assert_eq!(
            reason(&driver.finish(stopped(StopCause::OwnerGone))),
            Some(&EndReason::Finished)
        );
    }

    /// Giving the owner lock up after the editor disconnected is the normal end of an adapter
    /// that stays. Losing it at any other time is not, and neither hides another failure.
    #[test]
    fn a_lock_given_up_on_purpose_is_told_apart_from_a_lost_one() {
        let lost = EndReason::Failed("the session lost its lock".into());
        let crashed = EndReason::AdapterFailed("it ended unexpectedly (signal 9)".into());
        let failed = EndReason::LaunchFailed("no answer in time".into());
        let owner_gone = || stopped(StopCause::OwnerGone);
        let disconnected = |runs: bool| {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.request(1);
            if runs {
                driver.run(1);
            }
            driver.send(notice(EditorEvent::Disconnecting));
            (driver, request)
        };

        // Before the deadline, this session still holds the lock.
        for wait in [0, 9] {
            let (mut driver, _) = disconnected(true);
            driver.wait(Duration::from_secs(wait));
            assert_eq!(reason(&driver.finish(owner_gone())), Some(&lost));
        }
        // Afterwards, only what really failed is a failure.
        for (end, expected) in [
            (owner_gone(), &EndReason::Finished),
            (CRASHED, &crashed),
            (None, &EndReason::HostLost),
        ] {
            let (mut driver, _) = disconnected(true);
            driver.wait(Duration::from_secs(10));
            assert_eq!(reason(&driver.finish(end)), Some(expected));
        }
        let (mut driver, _) = disconnected(false);
        driver.wait(Duration::from_secs(10));
        assert!(matches!(
            reason(&driver.finish(owner_gone())),
            Some(EndReason::LaunchFailed(_))
        ));
        // Also when the host never reports, and the failure came after the lock was given up.
        for late_failure in [false, true] {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.run(1);
            driver.send(notice(EditorEvent::Ended));
            driver.wait(Duration::from_secs(10));
            if late_failure {
                assert!(driver.fail(&request, "no answer in time").is_empty());
            }
            assert!(driver.wait(Duration::from_secs(14)).is_empty());
            assert_eq!(
                reason(&driver.wait(Duration::from_secs(1))),
                Some(if late_failure {
                    &failed
                } else {
                    &EndReason::Finished
                })
            );
        }
    }

    #[test]
    fn a_program_created_while_ending_is_never_allowed_to_run() {
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.send(Input::End { force: false });
        assert!(matches!(driver.launch(&request)[..], [Action::Deny { .. }]));
        assert_eq!(driver.session.connecting(), None);
        assert!(
            driver
                .send(Input::StreamsConnected {
                    generation: request.generation
                })
                .is_empty()
        );
        let next = driver.request(2);
        assert!(matches!(
            driver.send(asks(next))[..],
            [Action::Refuse { .. }]
        ));
    }

    #[test]
    fn missing_streams_and_failed_launches_end_the_session() {
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.launch(&request);
        let actions = driver.wait(Duration::from_secs(5));
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::Deny { .. }))
        );
        assert!(matches!(
            reason(&driver.finish(IN_ORDER)),
            Some(EndReason::LaunchFailed(message)) if message.contains("output")
        ));

        // With its streams but without a guard, the hook gets more time to say why.
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.launch(&request);
        driver.send(Input::StreamsConnected {
            generation: request.generation,
        });
        assert!(driver.wait(Duration::from_secs(14)).is_empty());
        driver.wait(Duration::from_secs(1));
        assert!(matches!(
            reason(&driver.finish(IN_ORDER)),
            Some(EndReason::LaunchFailed(message)) if message.contains("guarded")
        ));

        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.send(Input::LaunchFailed {
            generation: request.generation,
            nonce: request.nonce,
            message: "no such file".into(),
        });
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::LaunchFailed("no such file".into()))
        );

        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request));
        assert!(driver.wait(Duration::from_secs(59)).is_empty());
        assert_eq!(
            driver.wait(Duration::from_secs(1))[0],
            Action::AskEditorToStop
        );
    }

    /// Every way a run can end without atc asking for it. The editor says the same each time.
    #[test]
    fn a_disconnected_editor_does_not_make_a_failure_a_success() {
        use StopCause::{Asked, EditorGone, OwnerGone};

        for (end, expected) in [
            (IN_ORDER, EndReason::Finished),
            (stopped(Asked), EndReason::Finished),
            (stopped(EditorGone), EndReason::Finished),
            (
                CRASHED,
                EndReason::AdapterFailed("it ended unexpectedly (signal 9)".into()),
            ),
            (
                Some(AdapterEnd::Exited { code: 1 }),
                EndReason::AdapterFailed("it ended unexpectedly (exit code 1)".into()),
            ),
            (None, EndReason::HostLost),
        ] {
            for notices in [
                &[][..],
                &[EditorEvent::Disconnecting],
                &[EditorEvent::Disconnecting, EditorEvent::Ended],
            ] {
                let mut driver = Driver::new();
                driver.attach();
                driver.run(1);
                for event in notices {
                    assert!(driver.send(notice(event.clone())).is_empty());
                }
                let expected = match (&end, notices) {
                    // Without a word, the editor did not end the session but itself.
                    (
                        Some(AdapterEnd::Stopped {
                            cause: StopCause::EditorGone,
                        }),
                        [],
                    ) => EndReason::EditorGone,
                    _ => expected.clone(),
                };
                assert_eq!(
                    reason(&driver.finish(end.clone())),
                    Some(&expected),
                    "{end:?} after {notices:?}"
                );
            }
        }
        for (end, is_failure) in [
            (IN_ORDER, false),
            (stopped(EditorGone), false),
            (stopped(OwnerGone), true),
            (CRASHED, true),
        ] {
            let mut driver = Driver::new();
            driver.attach();
            driver.run(1);
            let actions = driver.finish(end);
            assert_eq!(reason(&actions).unwrap().is_failure(), is_failure);
            // Nothing is accepted after the end.
            let request = driver.request(2);
            assert!(driver.send(asks(request)).is_empty());
        }
    }

    #[test]
    fn a_session_whose_program_never_ran_is_a_failure_with_a_reason() {
        // Before the first request: an adapter that failed before it asked for a run looks the
        // same.
        let mut driver = Driver::new();
        driver.attach();
        driver.send(notice(EditorEvent::Disconnecting));
        assert!(matches!(
            reason(&driver.finish(IN_ORDER)),
            Some(EndReason::LaunchFailed(message)) if message.contains("before the program ran")
        ));
        // While the program is prepared or created, the user stopped it in the editor (I-3 of
        // DBG2_1_REVIEW_R1.md). What the hook reported before that still is a failure, also when
        // it was read in the same look as the Stop, which the owner passes on first.
        for (created, failed_before) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            if created {
                driver.launch(&request);
            }
            driver.send(stop_read());
            if failed_before {
                driver.send(Input::LaunchFailed {
                    generation: request.generation,
                    nonce: request.nonce.clone(),
                    message: "the program could not be loaded".into(),
                });
            }
            driver.send(notice(EditorEvent::Disconnecting));
            // What the Stop made of it afterwards is no failure.
            driver.send(Input::LaunchFailed {
                generation: request.generation,
                nonce: request.nonce,
                message: STOPPED.into(),
            });
            let expected = match failed_before {
                false => EndReason::Finished,
                true => EndReason::LaunchFailed("the program could not be loaded".into()),
            };
            assert_eq!(
                reason(&driver.finish(IN_ORDER)),
                Some(&expected),
                "created: {created}"
            );
        }

        // What the host says wins over what the editor makes of it, in both orders.
        let not_started = || {
            Some(AdapterEnd::NotStarted {
                message: "no lldb-dap".into(),
            })
        };
        let expected = EndReason::AdapterNotStarted(Some("no lldb-dap".into()));
        for event in [
            EditorEvent::Ended,
            EditorEvent::StartFailed {
                message: "did not start".into(),
            },
        ] {
            let mut driver = Driver::new();
            driver.attach();
            assert!(driver.send(notice(event)).is_empty());
            assert_eq!(reason(&driver.finish(not_started())), Some(&expected));
        }

        // Without a better one, the editor's own reason is passed on.
        let failed = || {
            notice(EditorEvent::StartFailed {
                message: "a task failed".into(),
            })
        };
        let mut driver = Driver::new();
        driver.send(Input::Claimed);
        assert_eq!(
            reason(&driver.send(failed())),
            Some(&EndReason::AdapterNotStarted(Some("a task failed".into())))
        );
        let mut driver = Driver::new();
        driver.attach();
        driver.send(failed());
        assert_eq!(
            reason(&driver.finish(stopped(StopCause::Asked))),
            Some(&EndReason::LaunchFailed("a task failed".into()))
        );
    }

    #[test]
    fn a_launch_that_fails_after_the_permission_is_still_a_failure() {
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.run(1);
        let actions = driver.fail(&request, "no answer in time");
        assert_eq!(actions[0], Action::AskEditorToStop);
        assert!(driver.fail(&request, "again").is_empty());
        driver.send(notice(EditorEvent::Disconnecting));
        let expected = EndReason::LaunchFailed("no answer in time".into());
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&expected));

        // Also when the failure is read together with the end of the adapter, or after the
        // editor gave up on an adapter that does not end.
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.run(1);
        driver.send(notice(EditorEvent::Ended));
        driver.wait(Duration::from_secs(10));
        driver.fail(&request, "no answer in time");
        assert_eq!(
            reason(&driver.finish(stopped(StopCause::OwnerGone))),
            Some(&expected)
        );
    }

    #[test]
    fn what_atc_asked_for_stays_the_reason_whatever_the_adapter_does() {
        for end in [IN_ORDER, CRASHED, stopped(StopCause::OwnerGone), None] {
            let mut driver = Driver::new();
            driver.attach();
            driver.run(1);
            driver.send(Input::End { force: true });
            assert_eq!(reason(&driver.finish(end)), Some(&EndReason::Requested));
        }
    }

    #[test]
    fn a_restart_that_the_end_of_the_adapter_interrupts_is_not_a_success() {
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(notice(EditorEvent::RestartRequested { restarts: 1 }));
        driver.send(notice(EditorEvent::Disconnecting));
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    #[test]
    fn a_program_that_the_adapter_lost_is_a_failure_unless_it_was_being_ended() {
        let lost = || Input::ProgramLost {
            start: START,
            restarts: 0,
        };
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(lost());
        driver.send(notice(EditorEvent::Disconnecting));
        // The adapter itself ends in order.
        assert!(matches!(
            reason(&driver.finish(IN_ORDER)),
            Some(EndReason::AdapterFailed(message)) if message.contains("lost")
        ));

        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(notice(EditorEvent::Disconnecting));
        assert!(driver.send(lost()).is_empty());
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&EndReason::Finished));
    }

    #[test]
    fn an_exit_code_is_shown_only_for_a_program_that_ended_by_itself() {
        let exited = || {
            notice(EditorEvent::Exited {
                restarts: 0,
                exit_code: 9,
            })
        };
        let generation = ExecutionGeneration::FIRST;
        let shown = |event| [Action::Notify(event)];

        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.launch(&request);
        assert!(driver.send(exited()).is_empty(), "it never ran");

        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        let event = Event::Exited {
            generation,
            exit_code: 9,
        };
        assert_eq!(driver.send(exited()), shown(event));

        for end in 0..3 {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.run(1);
            driver.send(match end {
                0 => Input::End { force: true },
                1 => notice(EditorEvent::Disconnecting),
                _ => Input::Unguarded {
                    generation,
                    nonce: request.nonce,
                },
            });
            assert_eq!(driver.send(exited()), shown(Event::Stopped { generation }));
        }
    }

    // From here on: adapters that the editor replaces for every Restart.

    impl Driver {
        /// A session whose first program runs.
        fn replacing() -> Self {
            let mut driver = Self::with(Restarts::NewAdapter);
            driver.attach();
            driver.run(1);
            driver
        }

        /// The editor ends the current adapter for a Restart.
        fn announce(&mut self) -> Vec<Action> {
            let start = self.id.0;
            self.send(about(start, EditorEvent::RestartRequested { restarts: 0 }))
        }

        /// The host of the next adapter registers.
        fn next_adapter(&mut self) -> Vec<Action> {
            self.id.0 += 1;
            self.adapter = Nonce::random().unwrap();
            self.send(Input::AdapterStarted {
                adapter: self.id,
                nonce: self.adapter.clone(),
                start: EditorStart(self.id.0),
            })
        }

        fn finish_adapter(&mut self, number: u32, end: Option<AdapterEnd>) -> Vec<Action> {
            self.send(Input::AdapterFinished {
                adapter: AdapterInstanceId(number),
                end,
            })
        }

        fn settle(&mut self, number: u32, found: Settled) -> Vec<Action> {
            self.send(Input::Settled {
                adapter: AdapterInstanceId(number),
                found,
            })
        }

        /// The next adapter asks for its generation. Nothing is known of the one before it yet.
        fn hold(&mut self, generation: u32) -> GenerationRequest {
            let request = self.request(generation);
            let actions = self.send(asks(request.clone()));
            assert!(actions.is_empty(), "{actions:?}");
            request
        }

        /// A prepared generation is created, connected, and guarded.
        fn start(&mut self, request: &GenerationRequest) -> Vec<Action> {
            assert!(self.launch(request).is_empty());
            assert!(self.guard(request).is_empty());
            self.send(Input::StreamsConnected {
                generation: request.generation,
            })
        }

        /// A whole Restart, from the announcement to the running program. The new adapter asks
        /// for `generation`, the number of the next request file, after the run before it.
        fn restart(&mut self, generation: u32) -> GenerationRequest {
            let old = self.id.0;
            let (running, _) = self.session.launching().expect("a program runs");
            // The run of the old adapter expires with the announcement (L-1 of the review).
            assert_eq!(self.announce(), expired(running.0));
            assert!(self.finish_adapter(old, IN_ORDER).is_empty());
            assert!(self.next_adapter().is_empty());
            let request = self.hold(generation);
            assert_eq!(
                self.settle(old, Settled::Gone),
                [Action::Prepare(request.clone())]
            );
            assert!(matches!(self.start(&request)[0], Action::Proceed { .. }));
            request
        }
    }

    fn expired(number: u32) -> [Action; 2] {
        let generation = ExecutionGeneration(number);
        [
            Action::Expire(generation),
            Action::Notify(Event::Expired { generation }),
        ]
    }

    /// Whether a program may be created or run because of `actions`.
    fn starts_something(actions: &[Action]) -> bool {
        actions
            .iter()
            .any(|action| matches!(action, Action::Prepare(_) | Action::Proceed { .. }))
    }

    fn refuses(actions: &[Action], request: &GenerationRequest) -> bool {
        actions.iter().any(
            |action| matches!(action, Action::Refuse { request: refused, .. } if refused == request),
        )
    }

    #[test]
    fn a_restart_with_a_new_adapter_keeps_the_session() {
        let mut driver = Driver::replacing();
        assert_eq!(driver.announce(), expired(1));
        // The program is ended for the Restart. That is neither an exit code nor a Stop, and
        // what the editor does with the old adapter is not the end of the session.
        for event in [
            EditorEvent::Exited {
                restarts: 0,
                exit_code: 0,
            },
            EditorEvent::Disconnecting,
            EditorEvent::Ended,
        ] {
            assert!(driver.send(about(1, event)).is_empty());
        }
        assert!(driver.finish_adapter(1, IN_ORDER).is_empty());
        assert_eq!(driver.session.launching(), None);
        assert_eq!(driver.session.connecting(), None);
        assert!(driver.session.settling().is_empty());

        assert!(driver.next_adapter().is_empty());
        assert_eq!(driver.session.settling(), [AdapterInstanceId(1)]);
        // The program of the old adapter may still run, so the new one has to wait.
        let second = driver.hold(2);
        assert_eq!(
            driver.settle(1, Settled::Gone),
            [Action::Prepare(second.clone())]
        );
        assert!(driver.session.settling().is_empty());
        assert_eq!(
            driver.start(&second),
            [
                Action::Proceed {
                    generation: LAST,
                    nonce: second.nonce
                },
                Action::Notify(Event::Started {
                    generation: LAST,
                    pid: 100
                }),
            ]
        );
        // The exit code of the new run is shown under its number.
        assert_eq!(
            driver.send(about(
                2,
                EditorEvent::Exited {
                    restarts: 0,
                    exit_code: 3
                }
            )),
            [Action::Notify(Event::Exited {
                generation: LAST,
                exit_code: 3
            })]
        );
        driver.send(about(2, EditorEvent::Disconnecting));
        let actions = driver.finish_adapter(2, IN_ORDER);
        assert_eq!(reason(&actions), Some(&EndReason::Finished));
    }

    #[test]
    fn restarts_can_follow_one_another_and_leave_no_deadline() {
        let mut driver = Driver::replacing();
        for number in 2..=6 {
            let request = driver.restart(number);
            assert_eq!(request.generation, ExecutionGeneration(number));
            assert_eq!(request.adapter, AdapterInstanceId(number));
            assert!(driver.wait(Duration::from_secs(3600)).is_empty());
        }
        let actions = driver.finish_adapter(6, CRASHED);
        assert!(matches!(
            reason(&actions),
            Some(EndReason::AdapterFailed(_))
        ));
    }

    /// The announcement is written first, but files of different processes can be read in
    /// another order, and the host of the old adapter can take its time.
    #[test]
    fn a_restart_does_not_depend_on_the_order_in_which_it_is_noticed() {
        for order in ["nfs", "nsf", "snf"] {
            let mut driver = Driver::replacing();
            let mut seen = Vec::new();
            for step in order.chars() {
                seen.extend(match step {
                    'n' => {
                        let event = EditorEvent::RestartRequested { restarts: 0 };
                        driver.send(about(1, event))
                    }
                    'f' => driver.finish_adapter(1, IN_ORDER),
                    _ => driver.next_adapter(),
                });
            }
            assert_eq!(seen, expired(1), "{order}");
            let request = driver.hold(2);
            let actions = driver.settle(1, Settled::Gone);
            assert_eq!(actions, [Action::Prepare(request)], "{order}");
        }

        // The user ends the session right after the Restart, before the host of the next
        // adapter registered. That host still comes.
        let mut driver = Driver::replacing();
        driver.announce();
        driver.finish_adapter(1, IN_ORDER);
        assert!(driver.send(about(2, EditorEvent::Disconnecting)).is_empty());
        driver.next_adapter();
        driver.send(about(2, EditorEvent::Ended));
        assert_eq!(
            reason(&driver.finish_adapter(2, stopped(StopCause::Asked))),
            Some(&EndReason::RestartNotConfirmed)
        );

        // An adapter that came and went before the announcement is not the next one.
        let mut driver = Driver::replacing();
        driver.next_adapter();
        assert!(driver.finish_adapter(2, IN_ORDER).is_empty());
        driver.id = AdapterInstanceId(1);
        assert_eq!(driver.announce(), expired(1));
        assert!(driver.session.settling().is_empty());
        assert!(driver.finish_adapter(1, IN_ORDER).is_empty());
        assert!(driver.wait(Duration::from_secs(19)).is_empty());
        assert_eq!(
            reason(&driver.wait(Duration::from_secs(1))),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    #[test]
    fn an_adapter_without_an_announced_restart_does_not_become_the_current_one() {
        let mut driver = Driver::replacing();
        let first = (driver.id, driver.adapter.clone());
        assert!(driver.next_adapter().is_empty());
        // Its Restart can still be announced. It ends before that, so it never is the next one.
        let request = driver.hold(2);
        let actions = driver.finish_adapter(2, CRASHED);
        assert!(refuses(&actions, &request));
        assert_eq!(actions.len(), 1, "{actions:?}");
        // What the editor says about it changes nothing.
        for event in [EditorEvent::Disconnecting, EditorEvent::Ended] {
            assert!(driver.send(about(2, event)).is_empty());
        }
        assert!(driver.session.settling().is_empty());
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
        (driver.id, driver.adapter) = first;
        let actions = driver.finish_adapter(1, IN_ORDER);
        assert_eq!(reason(&actions), Some(&EndReason::Finished));

        // Neither does one that is not the next one, although a Restart was announced.
        for (adapter, start) in [(1, 2), (3, 2), (2, 1), (2, 0)] {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            let nonce = Nonce::random().unwrap();
            driver.send(Input::AdapterStarted {
                adapter: AdapterInstanceId(adapter),
                nonce: nonce.clone(),
                start: EditorStart(start),
            });
            let request = GenerationRequest {
                adapter: AdapterInstanceId(adapter),
                adapter_nonce: nonce,
                ..driver.request(2)
            };
            let actions = driver.send(asks(request.clone()));
            assert!(refuses(&actions, &request), "{adapter} {start}");
            assert!(!starts_something(&actions), "{adapter} {start}");
        }
    }

    #[test]
    fn what_comes_late_from_an_old_adapter_is_not_about_the_new_one() {
        // Before and after the new program runs.
        for runs in [false, true] {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.next_adapter();
            let request = driver.hold(2);
            if runs {
                driver.settle(1, Settled::Gone);
                driver.start(&request);
            }
            let stage = driver.session.launching();
            for event in [
                EditorEvent::RestartRequested { restarts: 0 },
                EditorEvent::Exited {
                    restarts: 0,
                    exit_code: 9,
                },
                // As if the old adapter had handled a Restart itself.
                EditorEvent::Exited {
                    restarts: 1,
                    exit_code: 9,
                },
                EditorEvent::StartFailed {
                    message: "late".into(),
                },
                EditorEvent::Disconnecting,
                EditorEvent::Ended,
            ] {
                assert!(driver.send(about(1, event.clone())).is_empty(), "{event:?}");
            }
            let lost = Input::ProgramLost {
                start: EditorStart(1),
                restarts: 0,
            };
            assert!(driver.send(lost).is_empty());
            assert!(!driver.session.is_dismissed(AdapterInstanceId(2)));
            // However it ended, it was replaced.
            assert!(driver.finish_adapter(1, CRASHED).is_empty());
            assert_eq!(driver.session.launching(), stage);
            if runs {
                assert!(driver.wait(Duration::from_secs(3600)).is_empty());
            }
        }
    }

    #[test]
    fn a_new_adapter_does_not_inherit_the_deadline_of_the_old_one() {
        let mut driver = Driver::replacing();
        driver.send(about(1, EditorEvent::Disconnecting));
        assert!(driver.wait(Duration::from_secs(9)).is_empty());
        driver.restart(2);
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
        // It has its own. The end of the editor's debug session is not an announcement.
        driver.send(about(2, EditorEvent::Ended));
        assert!(!driver.session.is_dismissed(AdapterInstanceId(2)));
        driver.send(about(2, EditorEvent::Disconnecting));
        assert!(driver.session.is_dismissed(AdapterInstanceId(2)));
        assert!(driver.wait(Duration::from_secs(9)).is_empty());
        let actions = driver.wait(Duration::from_secs(1));
        assert!(actions.contains(&Action::ReleaseOwnership));
        assert_eq!(
            reason(&driver.finish_adapter(2, stopped(StopCause::OwnerGone))),
            Some(&EndReason::Finished)
        );
    }

    #[test]
    fn a_restart_whose_adapter_does_not_come_ends_the_session() {
        // Nothing happens. There is no adapter to end any more, so nothing is waited for.
        let mut driver = Driver::replacing();
        driver.announce();
        driver.finish_adapter(1, IN_ORDER);
        assert!(driver.wait(Duration::from_secs(19)).is_empty());
        let actions = driver.wait(Duration::from_secs(1));
        assert_eq!(
            actions,
            [
                Action::AskEditorToStop,
                Action::ReleaseOwnership,
                Action::Finish(End::unidentified(EndReason::RestartNotConfirmed))
            ]
        );

        // The old adapter does not end either. It is ended without the editor.
        let mut driver = Driver::replacing();
        driver.announce();
        assert_eq!(
            driver.wait(Duration::from_secs(20)),
            [Action::AskEditorToStop, Action::Notify(Event::Stopping)]
        );
        assert!(
            driver
                .wait(Duration::from_secs(5))
                .contains(&Action::ReleaseOwnership)
        );
        assert_eq!(
            reason(&driver.finish_adapter(1, stopped(StopCause::OwnerGone))),
            Some(&EndReason::RestartNotConfirmed)
        );

        // It came, but did not ask for a generation.
        let mut driver = Driver::replacing();
        driver.announce();
        driver.finish_adapter(1, IN_ORDER);
        driver.next_adapter();
        assert_eq!(
            reason(&driver.finish_adapter(2, IN_ORDER)),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    #[test]
    fn the_failure_of_a_new_adapter_is_passed_on_at_once() {
        let failed = |message: &str| EditorEvent::StartFailed {
            message: message.into(),
        };
        // Its host never registered, so only the editor can tell. That it tells the adapter to
        // end is not enough: its host can still come.
        for finished in [true, false] {
            let mut driver = Driver::replacing();
            driver.announce();
            if finished {
                driver.finish_adapter(1, IN_ORDER);
            }
            assert!(driver.send(about(2, EditorEvent::Disconnecting)).is_empty());
            for (event, message) in [
                (failed("no host"), Some("no host")),
                (EditorEvent::Ended, None),
            ] {
                let mut driver = Driver::replacing();
                driver.announce();
                if finished {
                    driver.finish_adapter(1, IN_ORDER);
                }
                let mut actions = driver.send(about(2, event));
                if !finished {
                    actions = driver.finish_adapter(1, IN_ORDER);
                }
                let expected = EndReason::AdapterNotStarted(message.map(Into::into));
                assert_eq!(reason(&actions), Some(&expected));
            }
        }

        // Its host registered and says why it started nothing, or it disappeared.
        for (end, expected) in [
            (
                Some(AdapterEnd::NotStarted {
                    message: "no debugger".into(),
                }),
                EndReason::AdapterNotStarted(Some("no debugger".into())),
            ),
            (None, EndReason::HostLost),
        ] {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver.next_adapter();
            driver.send(about(2, EditorEvent::Disconnecting));
            let actions = driver.finish_adapter(2, end);
            assert_eq!(reason(&actions), Some(&expected));
        }

        // It runs, but its program cannot be started.
        let mut driver = Driver::replacing();
        driver.announce();
        driver.finish_adapter(1, IN_ORDER);
        driver.next_adapter();
        let request = driver.hold(2);
        driver.settle(1, Settled::Gone);
        driver.fail(&request, "no such file");
        driver.send(about(2, EditorEvent::Disconnecting));
        assert_eq!(
            reason(&driver.finish_adapter(2, IN_ORDER)),
            Some(&EndReason::LaunchFailed("no such file".into()))
        );
    }

    /// VS Code ignores a Stop between two adapters. atc does not ignore what it accepted.
    #[test]
    fn an_end_that_is_asked_for_during_a_restart_is_carried_out() {
        for force in [false, true] {
            // The old adapter has not ended yet.
            let mut driver = Driver::replacing();
            driver.announce();
            let actions = driver.send(Input::End { force });
            assert_eq!(actions[0], Action::AskEditorToStop);
            assert_eq!(actions.contains(&Action::ReleaseOwnership), force);
            assert!(driver.next_adapter().is_empty());
            let request = driver.request(2);
            let actions = driver.send(asks(request.clone()));
            assert!(refuses(&actions, &request));
            let actions = driver.finish_adapter(1, IN_ORDER);
            assert_eq!(reason(&actions), Some(&EndReason::Requested));

            // No adapter is there, so the session is over at once.
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            let actions = driver.send(Input::End { force });
            assert_eq!(
                actions,
                [
                    Action::AskEditorToStop,
                    Action::ReleaseOwnership,
                    Action::Finish(End::new(EndReason::Requested, EndKind::EndedByCaller))
                ]
            );
            assert!(driver.next_adapter().is_empty());
            let request = driver.request(2);
            assert!(driver.send(asks(request)).is_empty());

            // The new adapter waits for an answer. It gets one, and nothing starts later.
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver.next_adapter();
            let request = driver.hold(2);
            let actions = driver.send(Input::End { force });
            assert!(refuses(&actions, &request));
            assert!(driver.settle(1, Settled::Gone).is_empty());
            let actions = driver.finish_adapter(2, stopped(StopCause::Asked));
            assert_eq!(reason(&actions), Some(&EndReason::Requested));
        }
    }

    #[test]
    fn nothing_starts_while_the_end_of_an_earlier_run_is_not_confirmed() {
        let waiting = || {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver.next_adapter();
            let request = driver.hold(2);
            (driver, request)
        };
        let failure = |mut driver: Driver| match reason(&driver.finish_adapter(2, IN_ORDER)) {
            Some(EndReason::LaunchFailed(message)) => message.clone(),
            other => panic!("{other:?}"),
        };

        let (mut driver, request) = waiting();
        assert!(driver.wait(Duration::from_secs(4)).is_empty());
        let actions = driver.wait(Duration::from_secs(1));
        assert!(refuses(&actions, &request));
        assert!(driver.settle(1, Settled::Gone).is_empty(), "too late");
        assert!(failure(driver).contains("the run before it has not ended"));

        let (mut driver, request) = waiting();
        let never = Settled::Never("its records are gone".into());
        let actions = driver.settle(1, never);
        assert!(refuses(&actions, &request));
        let message = failure(driver);
        assert!(message.contains("not confirmed to have ended: its records are gone"));

        // The next Restart does not make the first run forgotten.
        let (mut driver, _) = waiting();
        driver.announce();
        driver.finish_adapter(2, IN_ORDER);
        driver.next_adapter();
        assert_eq!(
            driver.session.settling(),
            [AdapterInstanceId(1), AdapterInstanceId(2)]
        );
        let request = driver.hold(3);
        assert!(driver.settle(2, Settled::Gone).is_empty());
        assert!(driver.settle(2, Settled::Gone).is_empty(), "known already");
        assert_eq!(driver.settle(1, Settled::Gone), [Action::Prepare(request)]);
    }

    #[test]
    fn one_adapter_runs_one_program_if_the_editor_replaces_it() {
        let mut driver = Driver::replacing();
        // As an adapter would do that handles Restart itself. The request is refused, but it is
        // the adapter's own in the next file, so it takes that number.
        let request = driver.request(2);
        let actions = driver.send(asks(request.clone()));
        assert!(refuses(&actions, &request));
        driver.restart(3);
        let request = driver.request(4);
        let actions = driver.send(asks(request.clone()));
        assert!(refuses(&actions, &request));
    }

    /// A Restart or a Stop explains an end only if nothing had failed before.
    #[test]
    fn a_failure_that_is_known_is_not_hidden_by_what_the_editor_announces_later() {
        for announcement in [
            EditorEvent::RestartRequested { restarts: 0 },
            EditorEvent::Disconnecting,
        ] {
            let mut driver = Driver::with(Restarts::NewAdapter);
            driver.attach();
            let request = driver.run(1);
            driver.fail(&request, "no answer in time");
            driver.send(about(1, announcement.clone()));
            assert!(driver.next_adapter().is_empty());
            assert_eq!(
                reason(&driver.finish_adapter(1, IN_ORDER)),
                Some(&EndReason::LaunchFailed("no answer in time".into()))
            );

            let mut driver = Driver::replacing();
            driver.send(Input::ProgramLost {
                start: START,
                restarts: 0,
            });
            driver.send(about(1, announcement.clone()));
            assert!(matches!(
                reason(&driver.finish_adapter(1, IN_ORDER)),
                Some(EndReason::AdapterFailed(_))
            ));

            // The adapter itself failed. Whoever judges its end passes that on.
            let mut driver = Driver::replacing();
            let actions = driver.finish_adapter(1, CRASHED);
            assert!(matches!(
                reason(&actions),
                Some(EndReason::AdapterFailed(_))
            ));
            assert!(driver.send(about(1, announcement)).is_empty());
        }

        // What fails because the editor already ends the old adapter is part of the Restart.
        let mut driver = Driver::with(Restarts::NewAdapter);
        driver.attach();
        let request = driver.run(1);
        assert_eq!(driver.announce(), expired(1));
        assert!(driver.fail(&request, "the debugger was ended").is_empty());
        assert!(driver.finish_adapter(1, None).is_empty());
    }

    // What the editor says about the next adapter of a Restart before its host is seen
    // (DBG1-WB review R1, M-1), and what a Restart takes back from the run it replaces (L-1).

    impl Driver {
        /// The first adapter was replaced and has ended. The host of the next one is not seen.
        fn between() -> Self {
            let mut driver = Self::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver
        }

        /// The current adapter asks for `generation`, the number of the next request file, and
        /// its program runs once the adapters before it are settled.
        fn run_after(&mut self, generation: u32, replaced: &[u32]) -> ExecutionGeneration {
            let request = self.hold(generation);
            for &number in replaced {
                self.settle(number, Settled::Gone);
            }
            assert!(matches!(self.start(&request)[0], Action::Proceed { .. }));
            request.generation
        }
    }

    fn exited(start: u32, exit_code: i64) -> Input {
        about(
            start,
            EditorEvent::Exited {
                restarts: 0,
                exit_code,
            },
        )
    }

    const RESTART: EditorEvent = EditorEvent::RestartRequested { restarts: 0 };

    /// P1: the user stops the session right after a Restart, before the host of the next
    /// adapter registers.
    #[test]
    fn a_stop_before_the_next_adapter_is_seen_is_kept_for_it() {
        let mut driver = Driver::between();
        assert!(driver.send(about(2, EditorEvent::Disconnecting)).is_empty());
        assert!(driver.session.is_dismissed_early(EditorStart(2)));
        assert!(!driver.session.is_dismissed_early(EditorStart(3)));
        driver.now += Duration::from_secs(3);
        assert!(driver.next_adapter().is_empty());
        assert!(driver.session.is_dismissed(AdapterInstanceId(2)));
        assert!(
            !driver.session.is_dismissed_early(EditorStart(2)),
            "it took effect"
        );
        // No program of the stopped adapter runs: its request gets none (DBG2-2).
        let request = driver.request(2);
        let actions = driver.send(asks(request.clone()));
        assert!(refuses(&actions, &request), "{actions:?}");
        assert!(!starts_something(&actions), "{actions:?}");
        assert!(!starts_something(&driver.settle(1, Settled::Gone)));
        // No program of it ran, so no exit code is its own.
        assert!(driver.send(exited(2, 0)).is_empty());
        // The deadline counts from the notice, not from the registration.
        assert!(driver.wait(Duration::from_secs(6)).is_empty());
        assert!(
            driver
                .wait(Duration::from_secs(1))
                .contains(&Action::ReleaseOwnership)
        );
        // The user stopped it while its run was on its way.
        assert_eq!(
            reason(&driver.finish_adapter(2, IN_ORDER)),
            Some(&EndReason::Finished)
        );
    }

    /// P1': the same Stop after the host registered.
    #[test]
    fn a_stop_after_the_next_adapter_is_seen_applies_to_it() {
        let mut driver = Driver::between();
        driver.next_adapter();
        assert!(driver.send(about(2, EditorEvent::Disconnecting)).is_empty());
        assert!(driver.session.is_dismissed(AdapterInstanceId(2)));
        assert!(driver.wait(Duration::from_secs(9)).is_empty());
        assert!(
            driver
                .wait(Duration::from_secs(1))
                .contains(&Action::ReleaseOwnership)
        );
    }

    /// P2: the user restarts again before the host of the next adapter registers.
    #[test]
    fn a_restart_before_the_next_adapter_is_seen_is_kept_for_it() {
        let mut driver = Driver::between();
        assert!(driver.send(about(2, RESTART)).is_empty());
        assert!(driver.next_adapter().is_empty());
        assert!(driver.session.is_dismissed(AdapterInstanceId(2)));
        // Its end is part of the Restart, and the adapter after it is accepted.
        assert!(driver.finish_adapter(2, IN_ORDER).is_empty());
        assert!(driver.next_adapter().is_empty());
        assert_eq!(
            driver.session.settling(),
            [AdapterInstanceId(1), AdapterInstanceId(2)]
        );
        // Adapter 2 asked for nothing, so the first number after run 1 is still free.
        let generation = driver.run_after(2, &[1, 2]);
        assert_eq!(generation, LAST);
        assert_eq!(
            driver.send(exited(3, 5)),
            [Action::Notify(Event::Exited {
                generation,
                exit_code: 5
            })]
        );
    }

    #[test]
    fn a_notice_has_the_same_effect_before_and_after_its_adapter_is_seen() {
        for event in [EditorEvent::Disconnecting, RESTART] {
            let trace = |early: bool| {
                let mut driver = Driver::between();
                if early {
                    driver.send(about(2, event.clone()));
                    driver.next_adapter();
                } else {
                    driver.next_adapter();
                    driver.send(about(2, event.clone()));
                }
                let dismissed = driver.session.is_dismissed(AdapterInstanceId(2));
                let mut steps = [9, 1, 10, 1]
                    .map(|seconds| driver.wait(Duration::from_secs(seconds)))
                    .to_vec();
                steps.push(driver.finish_adapter(2, stopped(StopCause::OwnerGone)));
                (dismissed, steps)
            };
            assert_eq!(trace(true), trace(false), "{event:?}");
        }
    }

    #[test]
    fn a_kept_notice_whose_deadline_has_passed_takes_effect_at_once() {
        let mut driver = Driver::between();
        driver.send(about(2, EditorEvent::Disconnecting));
        driver.now += Duration::from_secs(11);
        driver.next_adapter();
        let actions = driver.wait(Duration::ZERO);
        assert!(actions.contains(&Action::ReleaseOwnership), "{actions:?}");
    }

    #[test]
    fn notices_about_other_adapters_are_not_kept_for_the_next_one() {
        let mut driver = Driver::between();
        for (start, event) in [
            // The old adapter is late.
            (1, EditorEvent::Disconnecting),
            (1, RESTART),
            // Numbers that no next adapter has.
            (0, EditorEvent::Disconnecting),
            (3, EditorEvent::Disconnecting),
            (3, RESTART),
            (3, EditorEvent::Ended),
        ] {
            assert!(driver.send(about(start, event)).is_empty());
        }
        driver.next_adapter();
        assert!(!driver.session.is_dismissed(AdapterInstanceId(2)));
        let generation = driver.run_after(2, &[1]);
        assert_eq!(
            driver.send(exited(2, 4)),
            [Action::Notify(Event::Exited {
                generation,
                exit_code: 4
            })]
        );
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
    }

    #[test]
    fn repeated_stops_and_restarts_do_not_move_their_deadlines() {
        // Kept for the next adapter.
        let mut driver = Driver::between();
        driver.send(about(2, EditorEvent::Disconnecting));
        driver.now += Duration::from_secs(5);
        driver.send(about(2, EditorEvent::Disconnecting));
        driver.now += Duration::from_secs(1);
        driver.next_adapter();
        assert!(driver.wait(Duration::from_secs(3)).is_empty());
        assert!(
            driver
                .wait(Duration::from_secs(1))
                .contains(&Action::ReleaseOwnership)
        );

        // A Restart that is kept counts from its own notice, not from the one before it.
        let mut driver = Driver::between();
        driver.now += Duration::from_secs(2);
        driver.send(about(2, RESTART));
        driver.now += Duration::from_secs(5);
        driver.send(about(2, RESTART));
        driver.now += Duration::from_secs(1);
        driver.next_adapter();
        assert!(driver.wait(Duration::from_secs(13)).is_empty());
        assert_eq!(
            driver.wait(Duration::from_secs(1))[0],
            Action::AskEditorToStop
        );

        // About the current adapter.
        let mut driver = Driver::replacing();
        driver.announce();
        driver.now += Duration::from_secs(15);
        driver.announce();
        assert!(driver.wait(Duration::from_secs(4)).is_empty());
        assert_eq!(
            driver.wait(Duration::from_secs(1))[0],
            Action::AskEditorToStop
        );
    }

    #[test]
    fn restarts_that_come_before_their_adapters_are_seen_follow_one_another() {
        let mut driver = Driver::between();
        for number in 2..=4 {
            assert!(driver.send(about(number, RESTART)).is_empty());
            assert!(driver.next_adapter().is_empty());
            assert!(driver.session.is_dismissed(AdapterInstanceId(number)));
            assert!(driver.finish_adapter(number, IN_ORDER).is_empty());
        }
        driver.next_adapter();
        let replaced = [1, 2, 3, 4];
        assert_eq!(
            driver.session.settling(),
            replaced.map(AdapterInstanceId).as_slice()
        );
        assert_eq!(driver.run_after(2, &replaced), LAST);
    }

    /// DBG1_WB_REVIEW_R2.md 2.4: the owner reads every notice of a look at once, but one host
    /// record per look. However many Restarts the user makes in one look, none of them is lost: each
    /// adapter in between is replaced once its host is seen, and the last one runs.
    #[test]
    fn many_restarts_in_one_look_are_kept_for_the_adapters_that_follow() {
        for restarts in [3, 4, 6] {
            let mut driver = Driver::replacing();
            // The look reads the record of adapter 2, and then every notice.
            assert!(driver.next_adapter().is_empty());
            for start in 1..=restarts {
                driver.send(about(start, RESTART));
            }
            assert!(driver.session.is_dismissed(AdapterInstanceId(2)));
            // The next looks read one record each.
            for number in 3..=restarts + 1 {
                driver.next_adapter();
                let replaced = number <= restarts;
                assert_eq!(
                    driver.session.is_dismissed(AdapterInstanceId(number)),
                    replaced,
                    "{restarts} restarts, adapter {number}"
                );
                if replaced {
                    // Its end is part of the Restart, not of the session.
                    assert!(driver.finish_adapter(number, IN_ORDER).is_empty());
                }
            }
            let replaced = (1..=restarts).collect::<Vec<_>>();
            assert_eq!(
                driver.session.settling(),
                replaced
                    .iter()
                    .map(|&number| AdapterInstanceId(number))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                driver.run_after(2, &replaced),
                ExecutionGeneration(2),
                "{restarts} restarts"
            );
        }
    }

    /// L-4 of DBG1_WB_REVIEW_R1.md: a number that the owner gave up is no adapter in between. The
    /// adapter after it follows the one before it; one after a number that a host registered with
    /// does not.
    #[test]
    fn an_adapter_after_a_number_that_was_given_up_follows_the_one_before() {
        let mut driver = Driver::replacing();
        driver.announce();
        driver.send(Input::Skipped {
            adapter: AdapterInstanceId(2),
        });
        driver.id.0 += 1;
        driver.next_adapter();
        assert_eq!(driver.id, AdapterInstanceId(3));
        assert_eq!(driver.session.settling(), [AdapterInstanceId(1)]);
        assert_eq!(driver.run_after(2, &[1]), ExecutionGeneration(2));

        // Without the number given up, adapter 3 is a stranger.
        let mut driver = Driver::replacing();
        driver.announce();
        driver.id.0 += 1;
        assert!(driver.next_adapter().is_empty());
        assert!(driver.session.settling().is_empty());
        assert!(!driver.session.is_dismissed(AdapterInstanceId(3)));
    }

    #[test]
    fn an_end_while_notices_are_kept_is_carried_out_without_them() {
        for force in [false, true] {
            // The old adapter has not ended yet.
            let mut driver = Driver::replacing();
            driver.announce();
            driver.send(about(2, EditorEvent::Disconnecting));
            let actions = driver.send(Input::End { force });
            assert_eq!(actions[0], Action::AskEditorToStop);
            assert!(driver.next_adapter().is_empty());
            assert!(!driver.session.is_dismissed(AdapterInstanceId(2)));
            let actions = driver.finish_adapter(1, IN_ORDER);
            assert_eq!(reason(&actions), Some(&EndReason::Requested));

            // It has ended, so the session is over at once.
            let mut driver = Driver::between();
            driver.send(about(2, RESTART));
            assert_eq!(
                reason(&driver.send(Input::End { force })),
                Some(&EndReason::Requested)
            );
            assert!(driver.next_adapter().is_empty());
        }
    }

    #[test]
    fn a_stop_and_an_exit_before_the_adapter_is_seen_never_show_a_normal_end() {
        let mut driver = Driver::between();
        assert!(driver.send(about(2, EditorEvent::Disconnecting)).is_empty());
        // No program of it can have run yet.
        assert!(driver.send(exited(2, 0)).is_empty());
        driver.next_adapter();
        // Nor afterwards: it was stopped before it asked for one.
        let request = driver.request(2);
        assert!(!starts_something(&driver.send(asks(request))));
        assert!(driver.send(exited(2, 0)).is_empty());
    }

    /// L-1: what the old run still waits for is answered, and its deadlines stop counting. What
    /// is not known about its processes still counts.
    #[test]
    fn a_restart_takes_back_what_the_run_it_replaces_was_given() {
        // The next adapter waits for the one before it when the user restarts once more.
        let mut driver = Driver::between();
        driver.next_adapter();
        let request = driver.hold(2);
        let actions = driver.announce();
        let refused = |actions: &[Action]| {
            actions
                .iter()
                .filter(|action| refuses(std::slice::from_ref(*action), &request))
                .count()
        };
        assert_eq!(refused(&actions), 1, "{actions:?}");
        assert!(actions.contains(&Action::Expire(LAST)));
        assert!(driver.settle(1, Settled::Gone).is_empty());
        assert!(driver.wait(Duration::from_secs(6)).is_empty());
        let actions = driver.send(Input::End { force: false });
        assert_eq!(refused(&actions), 0, "{actions:?}");

        // The program exists and waits for its permission, or is about to be created.
        for created in [true, false] {
            let mut driver = Driver::with(Restarts::NewAdapter);
            driver.attach();
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            if created {
                driver.launch(&request);
            }
            let actions = driver.announce();
            let denied = actions.iter().filter(|action| {
                matches!(action, Action::Deny { generation, nonce, .. }
                    if *generation == request.generation && *nonce == request.nonce)
            });
            assert_eq!(denied.count(), 1, "{actions:?}");
            assert!(driver.wait(Duration::from_secs(6)).is_empty());
            let unguarded = Input::Unguarded {
                generation: request.generation,
                nonce: request.nonce.clone(),
            };
            assert!(driver.send(unguarded).is_empty());
            assert!(driver.fail(&request, "ended for the Restart").is_empty());
            assert!(driver.finish_adapter(1, IN_ORDER).is_empty());
            driver.next_adapter();
            let next = driver.hold(1 + 1);
            // Whether the old program is gone is still asked.
            let actions = driver.settle(1, Settled::Never("its records are gone".into()));
            assert!(refuses(&actions, &next));
            assert!(matches!(
                reason(&driver.finish_adapter(2, IN_ORDER)),
                Some(EndReason::LaunchFailed(message)) if message.contains("not confirmed")
            ));
        }

        // The guard of a running program disappears while the editor ends it.
        let mut driver = Driver::with(Restarts::NewAdapter);
        driver.attach();
        let request = driver.run(1);
        driver.announce();
        let unguarded = Input::Unguarded {
            generation: request.generation,
            nonce: request.nonce,
        };
        assert!(driver.send(unguarded).is_empty());
        assert!(driver.finish_adapter(1, IN_ORDER).is_empty());
    }

    #[test]
    fn what_is_kept_for_the_next_adapter_is_bounded_and_dropped_at_the_end() {
        let mut driver = Driver::between();
        for _ in 0..50 {
            for (start, event) in [
                (2, EditorEvent::Disconnecting),
                (2, RESTART),
                (3, EditorEvent::Disconnecting),
                (1, RESTART),
            ] {
                driver.send(about(start, event));
                driver.now += Duration::from_millis(10);
            }
        }
        // One of each kind for each adapter after the current one, also beyond the next one.
        let kept = |driver: &Driver| {
            let mut kept = driver
                .session
                .early
                .iter()
                .map(|early| (early.start.0, early.kind))
                .collect::<Vec<_>>();
            kept.sort_by_key(|&(start, kind)| (start, kind == Dismissal::Restart));
            kept
        };
        assert_eq!(
            kept(&driver),
            [
                (2, Dismissal::Stop),
                (2, Dismissal::Restart),
                (3, Dismissal::Stop)
            ]
        );
        // Not for adapters that nothing written yet can be about.
        let beyond = 1 + KEPT_AHEAD + 1;
        driver.send(about(beyond, EditorEvent::Disconnecting));
        driver.send(about(beyond, RESTART));
        assert_eq!(kept(&driver).len(), 3);
        driver.send(Input::End { force: false });
        assert!(driver.session.early.is_empty());

        // A chain of Restarts is kept as far as the editor can have written it, and no further.
        let mut driver = Driver::between();
        for start in 2..=KEPT_AHEAD + 2 {
            driver.send(about(start, RESTART));
        }
        let kept = kept(&driver);
        assert_eq!(kept.len() as u32, KEPT_AHEAD);
        assert_eq!(kept.last(), Some(&(1 + KEPT_AHEAD, Dismissal::Restart)));

        // An adapter that handles Restart itself has no next one.
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        for event in [EditorEvent::Disconnecting, RESTART] {
            driver.send(about(2, event));
        }
        assert!(driver.session.early.is_empty());
    }

    // An adapter whose Restart was announced asks for a generation (DBG1-WB review R2, N-1).

    impl Driver {
        /// The current adapter asks for `generation`, the number of the next request file.
        /// Returns the request and what was done about it.
        fn ask(&mut self, generation: u32) -> (GenerationRequest, Vec<Action>) {
            let request = self.request(generation);
            let actions = self.send(asks(request.clone()));
            (request, actions)
        }
    }

    /// Whether `actions` refuse `request` because the program is restarted, and do nothing
    /// else for it.
    fn refused_for_the_restart(actions: &[Action], request: &GenerationRequest) -> bool {
        let refused = actions.iter().any(|action| {
            matches!(action, Action::Refuse { request: refused, message, .. }
                if refused == request && message == "the program is restarted")
        });
        refused && !starts_something(actions)
    }

    /// A: the Restart of the next adapter is announced before its host is seen.
    #[test]
    fn an_adapter_announced_for_a_restart_before_it_is_seen_starts_no_program() {
        let mut driver = Driver::between();
        driver.now += Duration::from_secs(2);
        driver.send(about(2, RESTART));
        driver.now += Duration::from_secs(1);
        driver.next_adapter();
        let (request, actions) = driver.ask(2);
        assert!(refused_for_the_restart(&actions, &request), "{actions:?}");
        // Nothing is prepared for it once the adapter before it is gone.
        assert!(driver.settle(1, Settled::Gone).is_empty());
        assert!(driver.finish_adapter(2, IN_ORDER).is_empty());
        // The Restart still has to be confirmed, 20 s after it was announced.
        assert!(driver.wait(Duration::from_secs(18)).is_empty());
        assert_eq!(
            reason(&driver.wait(Duration::from_secs(1))),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    /// B: the Restart is announced after the host is seen and before it asks.
    #[test]
    fn an_adapter_announced_for_a_restart_after_it_is_seen_starts_no_program() {
        let mut driver = Driver::between();
        driver.next_adapter();
        driver.announce();
        let (request, actions) = driver.ask(2);
        assert!(refused_for_the_restart(&actions, &request), "{actions:?}");
        assert!(driver.finish_adapter(2, IN_ORDER).is_empty());
        assert!(driver.wait(Duration::from_secs(19)).is_empty());
        // The adapter after it is the next one, and its program runs. The refused request took
        // the request file 2, so this one comes in file 3.
        assert!(driver.next_adapter().is_empty());
        let generation = driver.run_after(3, &[1, 2]);
        assert_eq!(generation, ExecutionGeneration(3));
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
    }

    /// C: the kept Restart has passed its deadline when the host is seen and asks at once.
    #[test]
    fn a_request_does_not_take_away_a_restart_deadline_that_has_passed() {
        let mut driver = Driver::between();
        driver.send(about(2, RESTART));
        driver.now += Duration::from_secs(21);
        driver.next_adapter();
        let (request, actions) = driver.ask(2);
        assert!(refused_for_the_restart(&actions, &request), "{actions:?}");
        let actions = driver.wait(Duration::ZERO);
        assert_eq!(
            actions.first(),
            Some(&Action::AskEditorToStop),
            "{actions:?}"
        );
        assert_eq!(
            reason(&driver.finish_adapter(2, stopped(StopCause::Asked))),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    // The number of a request is that of its file, and only this module counts them (DBG1-WB
    // review R2, 2.4). `requests_tests.rs` has the same with the real files. The numbers below
    // are fixed, as the files would have them.

    /// Run 1 runs. The request in file 2 is refused because its adapter is replaced, but it took
    /// file 2. The next adapter asks in file 3 and gets run 3.
    #[test]
    fn a_refused_request_takes_its_number_but_no_run() {
        for comes in [true, false] {
            let mut driver = Driver::replacing();
            assert_eq!(
                driver.session.launching(),
                Some((ExecutionGeneration::FIRST, false))
            );
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver.next_adapter();
            driver.announce();
            let (refused, actions) = driver.ask(2);
            assert!(refused_for_the_restart(&actions, &refused), "{actions:?}");
            assert_eq!(driver.session.next_request(), Some(RequestNumber(3)));
            assert_eq!(driver.session.launching(), None, "there is no run 2");
            assert!(driver.finish_adapter(2, IN_ORDER).is_empty());
            assert!(driver.wait(Duration::from_secs(19)).is_empty());
            if !comes {
                // The refusal did not take the deadline of the Restart away.
                assert_eq!(
                    reason(&driver.wait(Duration::from_secs(1))),
                    Some(&EndReason::RestartNotConfirmed)
                );
                continue;
            }
            driver.next_adapter();
            let request = driver.hold(3);
            // Run 3 waits until nothing of the adapters of runs 1 and 2 runs any more.
            assert!(driver.settle(1, Settled::Gone).is_empty());
            assert_eq!(
                driver.settle(2, Settled::Gone),
                [Action::Prepare(request.clone())]
            );
            let third = ExecutionGeneration(3);
            assert_eq!(
                driver.start(&request),
                [
                    Action::Proceed {
                        generation: third,
                        nonce: request.nonce.clone()
                    },
                    Action::Notify(Event::Started {
                        generation: third,
                        pid: 100
                    }),
                ]
            );
            assert_eq!(
                driver.send(exited(3, 5)),
                [Action::Notify(Event::Exited {
                    generation: third,
                    exit_code: 5
                })]
            );
            assert!(driver.wait(Duration::from_secs(3600)).is_empty());
        }
    }

    /// What is not from the current adapter uses its number up too, and the session goes on. A
    /// file that is decided, or not yet its turn, changes nothing however often it comes.
    #[test]
    fn every_request_uses_its_number_up_once() {
        let mut driver = Driver::between();
        let first = (driver.id, driver.adapter.clone());
        driver.next_adapter();
        let mut foreign = driver.request(2);
        foreign.adapter_nonce = Nonce::random().unwrap();
        let old = GenerationRequest {
            adapter: first.0,
            adapter_nonce: first.1,
            ..driver.request(3)
        };
        for request in [foreign, old] {
            let number = request.generation.0;
            assert_eq!(driver.session.next_request(), Some(RequestNumber(number)));
            let actions = driver.send(asks(request.clone()));
            assert!(refuses(&actions, &request), "{actions:?}");
            assert_eq!(actions.len(), 1, "{actions:?}");
            let next = Some(RequestNumber(number + 1));
            assert_eq!(driver.session.next_request(), next);
            // Again, and the one after the next.
            for again in [request, driver.request(number + 2)] {
                assert!(driver.send(asks(again)).is_empty());
                assert_eq!(driver.session.next_request(), next);
            }
        }
        // The current adapter still gets its run, under the number of its file, and none of
        // the others took the deadline of the Restart.
        assert!(driver.wait(Duration::from_secs(19)).is_empty());
        assert_eq!(driver.run_after(4, &[1]), ExecutionGeneration(4));
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
    }

    /// The host wrote its record before the request, but it is seen after it.
    #[test]
    fn a_request_waits_for_its_host_to_be_seen() {
        // The first adapter of a session, for both kinds.
        for restarts in [Restarts::WithinAdapter, Restarts::NewAdapter] {
            let mut driver = Driver::with(restarts);
            driver.send(Input::Claimed);
            let request = driver.hold(1);
            assert_eq!(
                driver.session.next_request(),
                None,
                "nothing is read meanwhile"
            );
            assert!(driver.wait(Duration::from_secs(2)).is_empty());
            let started = Input::AdapterStarted {
                adapter: driver.id,
                nonce: driver.adapter.clone(),
                start: START,
            };
            assert_eq!(driver.send(started), [Action::Prepare(request.clone())]);
            assert_eq!(driver.session.next_request(), Some(RequestNumber(2)));
            // Waiting did not give the program more time: 60 s count from the request.
            assert!(driver.wait(Duration::from_secs(57)).is_empty());
            assert_eq!(
                driver.wait(Duration::from_secs(1))[0],
                Action::AskEditorToStop
            );
        }
    }

    /// The same for the next adapter of a Restart, whatever is seen last: its host, or the
    /// announcement. The old program still has to be gone first.
    #[test]
    fn a_request_waits_for_the_restart_that_it_belongs_to() {
        // `n`: the announcement, `s`: the host, `q`: its request.
        for order in ["nsq", "nqs", "snq", "sqn", "qns", "qsn"] {
            let mut driver = Driver::replacing();
            let next = AdapterInstanceId(2);
            let nonce = Nonce::random().unwrap();
            let request = GenerationRequest {
                adapter: next,
                adapter_nonce: nonce.clone(),
                ..driver.request(2)
            };
            let mut seen = Vec::new();
            for step in order.chars() {
                seen.extend(driver.send(match step {
                    'n' => about(1, RESTART),
                    's' => Input::AdapterStarted {
                        adapter: next,
                        nonce: nonce.clone(),
                        start: EditorStart(2),
                    },
                    _ => asks(request.clone()),
                }));
            }
            assert_eq!(seen, expired(1), "{order}");
            driver.finish_adapter(1, IN_ORDER);
            assert!(driver.wait(Duration::from_secs(4)).is_empty(), "{order}");
            let actions = driver.settle(1, Settled::Gone);
            assert_eq!(actions, [Action::Prepare(request.clone())], "{order}");
            assert!(matches!(driver.start(&request)[0], Action::Proceed { .. }));
            assert!(driver.wait(Duration::from_secs(3600)).is_empty());
        }
    }

    /// Waiting gives up after 3 s, and never makes another deadline later.
    #[test]
    fn a_request_does_not_wait_forever() {
        // The Restart is never announced. The running program is not disturbed.
        let mut driver = Driver::replacing();
        driver.next_adapter();
        let request = driver.hold(2);
        assert!(driver.wait(Duration::from_millis(2999)).is_empty());
        let actions = driver.wait(Duration::from_millis(1));
        assert!(
            matches!(&actions[..], [Action::Refuse { request: refused, message, .. }]
                if *refused == request && message.contains("not announced in time")),
            "{actions:?}"
        );
        assert_eq!(driver.session.next_request(), Some(RequestNumber(3)));
        assert_eq!(
            driver.session.launching(),
            Some((ExecutionGeneration::FIRST, false))
        );
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());

        // What it waited for comes when the time is over, before the next look at the clock.
        let mut driver = Driver::between();
        let request = {
            driver.id = AdapterInstanceId(2);
            driver.hold(2)
        };
        driver.now += Duration::from_secs(3);
        let started = Input::AdapterStarted {
            adapter: driver.id,
            nonce: driver.adapter.clone(),
            start: EditorStart(2),
        };
        let actions = driver.send(started);
        assert!(refuses(&actions, &request), "{actions:?}");
        assert!(!starts_something(&actions), "{actions:?}");
        // The Restart is still not confirmed, 20 s after its announcement.
        assert!(driver.wait(Duration::from_secs(16)).is_empty());
        assert_eq!(
            driver.wait(Duration::from_secs(1))[0],
            Action::AskEditorToStop
        );

        // The deadline of the Restart comes first. The request is answered once.
        for is_seen in [false, true] {
            let mut driver = Driver::between();
            driver.now += Duration::from_secs(18);
            driver.id = AdapterInstanceId(2);
            let request = driver.hold(2);
            driver.now += Duration::from_secs(2);
            let mut actions = Vec::new();
            if is_seen {
                actions.extend(driver.send(Input::AdapterStarted {
                    adapter: driver.id,
                    nonce: driver.adapter.clone(),
                    start: EditorStart(2),
                }));
            }
            actions.extend(driver.wait(Duration::ZERO));
            let refusals = actions
                .iter()
                .filter(|action| matches!(action, Action::Refuse { .. }));
            assert_eq!(refusals.count(), 1, "{actions:?}");
            assert!(refuses(&actions, &request));
            assert!(!starts_something(&actions));
            assert!(actions.contains(&Action::AskEditorToStop), "{actions:?}");
        }

        // An adapter that handles Restart itself: without this run there is no session.
        let mut driver = Driver::new();
        driver.send(Input::Claimed);
        let request = driver.hold(1);
        let actions = driver.wait(Duration::from_secs(3));
        assert!(refuses(&actions, &request));
        assert!(matches!(
            reason(&actions),
            Some(EndReason::Failed(message)) if message.contains("did not register in time")
        ));
    }

    /// Neither the caller nor the end of the old adapter leaves a request without an answer.
    #[test]
    fn a_request_that_waits_is_refused_when_the_session_ends() {
        for force in [false, true] {
            let mut driver = Driver::replacing();
            driver.next_adapter();
            let request = driver.hold(2);
            let actions = driver.send(Input::End { force });
            assert!(refuses(&actions, &request), "{actions:?}");
            // Nothing starts it later.
            for input in [about(1, RESTART), Input::Tick, asks(request)] {
                assert!(!starts_something(&driver.send(input)));
            }
            assert_eq!(
                reason(&driver.finish_adapter(1, IN_ORDER)),
                Some(&EndReason::Requested)
            );

            // No adapter is known, so the session is over at once.
            for mut driver in [Driver::between(), Driver::with(Restarts::NewAdapter)] {
                driver.id = AdapterInstanceId(2);
                let number = driver.session.next_request().unwrap().0;
                let request = driver.hold(number);
                let actions = driver.send(Input::End { force });
                assert!(refuses(&actions, &request), "{actions:?}");
                assert_eq!(reason(&actions), Some(&EndReason::Requested));
            }
        }

        // The adapter that runs a program ends without an announcement.
        let mut driver = Driver::replacing();
        driver.next_adapter();
        let request = driver.hold(2);
        let actions = driver.finish_adapter(1, CRASHED);
        assert!(refuses(&actions, &request), "{actions:?}");
        assert!(matches!(
            reason(&actions),
            Some(EndReason::AdapterFailed(_))
        ));
    }

    // From here on: a Stop in the editor, which no program of the stopped adapter outlives
    // (DBG2-2, DBG2_DESIGN.md 5.7).

    /// Whether `actions` let a program run.
    fn proceeds(actions: &[Action]) -> bool {
        actions
            .iter()
            .any(|action| matches!(action, Action::Proceed { .. }))
    }

    fn denies(actions: &[Action], request: &GenerationRequest) -> bool {
        actions.iter().any(|action| {
            matches!(action, Action::Deny { generation, nonce, message }
                if *generation == request.generation && *nonce == request.nonce
                    && message == STOPPED)
        })
    }

    /// The owner read the Stop of the current adapter, and passes it on ahead of the rest.
    fn stop_read() -> Input {
        stop_read_of(START.0, false)
    }

    /// `after_end` as the owner found it.
    fn stop_read_of(start: u32, after_end: bool) -> Input {
        Input::StopNoticed {
            start: EditorStart(start),
            after_end,
        }
    }

    #[test]
    fn no_program_runs_once_a_stop_is_read_at_whatever_step_it_waits() {
        // The Stop comes while the program is created, while its streams are not connected, and
        // while it is not guarded. What the owner read with it comes after it.
        for step in 0..3 {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            let mut actions = Vec::new();
            if step > 0 {
                driver.launch(&request);
            }
            if step > 1 {
                driver.send(Input::StreamsConnected {
                    generation: request.generation,
                });
            }
            actions.extend(driver.send(stop_read()));
            if step == 0 {
                assert!(actions.is_empty(), "nothing to deny yet: {actions:?}");
                actions.extend(driver.launch(&request));
            }
            assert!(denies(&actions, &request), "step {step}: {actions:?}");
            let mut later = driver.guard(&request);
            later.extend(driver.send(Input::StreamsConnected {
                generation: request.generation,
            }));
            later.extend(driver.send(notice(EditorEvent::Disconnecting)));
            assert!(!proceeds(&later), "step {step}: {later:?}");
            assert!(
                !later
                    .iter()
                    .any(|action| matches!(action, Action::Deny { .. } | Action::Notify(_))),
                "denied once, and nothing started: {later:?}"
            );
            // The hook ended the program it was not allowed to run. The time for the connection
            // or the guard is no reason to end it as a failure.
            assert!(driver.fail(&request, STOPPED).is_empty());
            assert!(driver.wait(Duration::from_secs(9)).is_empty());
            assert_eq!(
                reason(&driver.finish(IN_ORDER)),
                Some(&EndReason::Finished),
                "step {step}"
            );
        }
    }

    /// The notice itself, without the owner's look ahead, stops the run in the same way.
    #[test]
    fn the_notice_of_a_stop_alone_also_denies_the_run() {
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.launch(&request);
        assert!(denies(
            &driver.send(notice(EditorEvent::Disconnecting)),
            &request
        ));
        assert!(!proceeds(&driver.guard(&request)));
        assert!(!proceeds(&driver.send(Input::StreamsConnected {
            generation: request.generation,
        })));
    }

    /// A permission that went out cannot be taken back: a Stop then ends the program as before.
    #[test]
    fn a_run_that_was_allowed_before_the_stop_stays_allowed() {
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.run(1);
        let actions = driver.send(stop_read());
        assert!(actions.is_empty(), "{actions:?}");
        assert!(driver.send(notice(EditorEvent::Disconnecting)).is_empty());
        assert_eq!(
            driver.send(about(
                1,
                EditorEvent::Exited {
                    restarts: 0,
                    exit_code: 0
                }
            )),
            [Action::Notify(Event::Stopped {
                generation: request.generation
            })]
        );
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&EndReason::Finished));

        // A failure that the hook reports after the permission still counts.
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.run(1);
        driver.send(stop_read());
        driver.send(notice(EditorEvent::Disconnecting));
        let actions = driver.fail(&request, "the program could not be resumed");
        assert!(
            actions.contains(&Action::Notify(Event::Stopping)),
            "{actions:?}"
        );
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::LaunchFailed(
                "the program could not be resumed".into()
            ))
        );
    }

    /// A Restart of an adapter that restarts itself is no Stop: the next run is allowed. A Stop
    /// after the Restart takes the next run, which is refused without a failure.
    #[test]
    fn a_restart_is_no_stop_but_a_stop_after_a_restart_takes_the_next_run() {
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(notice(EditorEvent::RestartRequested { restarts: 1 }));
        driver.run(2);

        driver.send(notice(EditorEvent::RestartRequested { restarts: 2 }));
        driver.send(stop_read());
        driver.send(notice(EditorEvent::Disconnecting));
        let request = driver.request(3);
        let actions = driver.send(asks(request.clone()));
        assert!(refuses(&actions, &request), "{actions:?}");
        assert!(!starts_something(&actions), "{actions:?}");
        assert!(reason(&actions).is_none(), "{actions:?}");
        // The Restart was answered, so it is not waited for.
        assert!(driver.wait(Duration::from_secs(9)).is_empty());
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&EndReason::Finished));
    }

    /// The Stop of an adapter that was replaced, or of one that is not there yet, does not stop the
    /// current one.
    #[test]
    fn the_stop_of_another_adapter_does_not_stop_the_current_one() {
        let mut driver = Driver::between();
        driver.next_adapter();
        // About the adapter before the Restart.
        assert!(driver.send(stop_read()).is_empty());
        assert!(driver.send(about(1, EditorEvent::Disconnecting)).is_empty());
        // About an adapter after the current one, which the editor has not started.
        assert!(driver.send(stop_read_of(3, false)).is_empty());
        let request = driver.hold(2);
        assert_eq!(
            driver.settle(1, Settled::Gone),
            [Action::Prepare(request.clone())]
        );
        assert!(proceeds(&driver.start(&request)));
    }

    /// A run that waits for the adapter before it is refused once its own adapter is stopped, and
    /// that adapter being settled later starts nothing.
    #[test]
    fn a_held_run_of_a_stopped_adapter_is_refused_at_once() {
        let mut driver = Driver::between();
        driver.next_adapter();
        let request = driver.hold(2);
        let actions = driver.send(stop_read_of(2, false));
        assert!(refuses(&actions, &request), "{actions:?}");
        assert!(driver.send(about(2, EditorEvent::Disconnecting)).is_empty());
        assert!(!starts_something(&driver.settle(1, Settled::Gone)));
        // Its deadline does not count as a failure either.
        assert!(driver.wait(Duration::from_secs(6)).is_empty());
        let actions = driver.send(Input::End { force: false });
        assert!(!refuses(&actions, &request), "refused once: {actions:?}");
    }

    /// A Stop does not hide an adapter that failed, a lost host, a lost guard, or a launch that
    /// failed before the Stop.
    #[test]
    fn a_failure_is_not_taken_for_a_stop() {
        for (end, expected) in [
            (
                CRASHED,
                EndReason::AdapterFailed("it ended unexpectedly (signal 9)".into()),
            ),
            (
                Some(AdapterEnd::Exited { code: 3 }),
                EndReason::AdapterFailed("it ended unexpectedly (exit code 3)".into()),
            ),
            (None, EndReason::HostLost),
            (
                stopped(StopCause::OwnerGone),
                EndReason::Failed("the session lost its lock".into()),
            ),
        ] {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            driver.launch(&request);
            driver.send(stop_read());
            driver.send(notice(EditorEvent::Disconnecting));
            assert_eq!(reason(&driver.finish(end)), Some(&expected));
        }

        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.launch(&request);
        driver.send(stop_read());
        let actions = driver.send(Input::Unguarded {
            generation: request.generation,
            nonce: request.nonce.clone(),
        });
        assert!(
            reason(&actions).is_none() && actions.contains(&Action::Notify(Event::Stopping)),
            "{actions:?}"
        );
        assert!(matches!(
            reason(&driver.finish(IN_ORDER)),
            Some(EndReason::Failed(message)) if message.contains("guard")
        ));

        // The editor said that it could not start its debug session.
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(asks(request.clone()));
        driver.send(notice(EditorEvent::StartFailed {
            message: "no program".into(),
        }));
        driver.send(stop_read());
        driver.send(notice(EditorEvent::Disconnecting));
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::LaunchFailed("no program".into()))
        );
    }

    // -----------------------------------------------------------------------------------------
    // What the end was (`EndKind`): only what the editor is certain of counts.

    /// The same as [`about`], from an extension that saw nothing that could make it mean something
    /// else.
    fn sure(start: u32, event: EditorEvent) -> Input {
        Input::Notice(EditorNotice {
            start: EditorStart(start),
            certain: true,
            launch_failed: false,
            event,
        })
    }

    fn exit(restarts: u32, exit_code: i64) -> EditorEvent {
        EditorEvent::Exited {
            restarts,
            exit_code,
        }
    }

    fn start_failed(message: &str) -> EditorEvent {
        EditorEvent::StartFailed {
            message: message.into(),
        }
    }

    fn end_of(actions: &[Action]) -> (EndReason, EndKind) {
        let end = actions.iter().find_map(|action| match action {
            Action::Finish(end) => Some((end.reason.clone(), end.kind)),
            _ => None,
        });
        end.unwrap_or_else(|| panic!("it did not end: {actions:?}"))
    }

    const EITHER: [Restarts; 2] = [Restarts::WithinAdapter, Restarts::NewAdapter];

    impl Driver {
        fn attached(restarts: Restarts) -> Self {
            let mut driver = Self::with(restarts);
            driver.attach();
            driver
        }

        fn running(restarts: Restarts) -> Self {
            let mut driver = Self::attached(restarts);
            driver.run(1);
            driver
        }

        /// The current adapter ends.
        fn over(&mut self, end: Option<AdapterEnd>) -> (EndReason, EndKind) {
            end_of(&self.finish_adapter(self.id.0, end))
        }

        /// One Restart until the program of `generation` runs, in the way of `restarts`. Returns
        /// how many times the current adapter has restarted then.
        fn again(&mut self, restarts: Restarts, generation: u32) -> u32 {
            match restarts {
                Restarts::WithinAdapter => {
                    let restarts = generation - 1;
                    self.send(notice(EditorEvent::RestartRequested { restarts }));
                    self.run(generation);
                    restarts
                }
                Restarts::NewAdapter => {
                    self.restart(generation);
                    0
                }
            }
        }
    }

    #[test]
    fn a_certain_exit_code_tells_how_the_program_ended_whatever_ends_the_session() {
        let codes = [
            (0, EndKind::Finished),
            (3, EndKind::RuntimeError { exit_code: 3 }),
            (
                -1_073_741_819,
                EndKind::RuntimeError {
                    exit_code: -1_073_741_819,
                },
            ),
        ];
        for restarts in EITHER {
            for (code, kind) in codes {
                let exited = || {
                    let mut driver = Driver::running(restarts);
                    driver.send(sure(1, exit(0, code)));
                    driver
                };
                // The editor ends its debug session after that, or the user stops it after a crash.
                for stop in [about, sure] {
                    let mut driver = exited();
                    driver.send(stop(1, EditorEvent::Disconnecting));
                    assert_eq!(driver.over(IN_ORDER), (EndReason::Finished, kind));
                }
                // atc asked for the end only after it.
                for force in [false, true] {
                    let mut driver = exited();
                    driver.send(Input::End { force });
                    assert_eq!(driver.over(IN_ORDER), (EndReason::Requested, kind));
                }
                let mut driver = exited();
                let gone = driver.over(stopped(StopCause::EditorGone));
                assert_eq!(gone, (EndReason::EditorGone, kind));
                // The adapter does not end by itself, and its host does not report.
                let mut driver = exited();
                driver.send(about(1, EditorEvent::Disconnecting));
                driver.wait(Duration::from_secs(10));
                let ended = end_of(&driver.wait(Duration::from_secs(15)));
                assert_eq!(ended, (EndReason::Finished, kind));
            }
        }
    }

    #[test]
    fn a_certain_stop_is_a_stop_and_nothing_else_is_taken_for_one() {
        for restarts in EITHER {
            // Whatever the debugger reports about a program that it ends, also if marked.
            for code in [None, Some(about(1, exit(0, 0))), Some(sure(1, exit(0, 0)))] {
                let mut driver = Driver::running(restarts);
                driver.send(sure(1, EditorEvent::Disconnecting));
                if let Some(code) = code {
                    driver.send(code);
                }
                let ended = driver.over(IN_ORDER);
                assert_eq!(ended, (EndReason::Finished, EndKind::StoppedInEditor));
            }
            // Without the editor's certainty, nothing tells a Stop from the end of the program.
            for notices in [
                vec![EditorEvent::Disconnecting],
                vec![exit(0, 0), EditorEvent::Disconnecting],
                vec![exit(0, 3), EditorEvent::Disconnecting],
                vec![EditorEvent::Ended],
                vec![],
            ] {
                let mut driver = Driver::running(restarts);
                for event in &notices {
                    driver.send(about(1, event.clone()));
                }
                let ended = driver.over(IN_ORDER);
                let expected = (EndReason::Finished, EndKind::Unidentified);
                assert_eq!(ended, expected, "{notices:?}");
            }
            // Only the first notice tells why the editor ends the adapter.
            let mut driver = Driver::running(restarts);
            driver.send(about(1, EditorEvent::Disconnecting));
            driver.send(sure(1, EditorEvent::Disconnecting));
            assert_eq!(driver.over(IN_ORDER).1, EndKind::Unidentified);
            // About another adapter.
            let mut driver = Driver::running(restarts);
            driver.send(sure(7, EditorEvent::Disconnecting));
            driver.send(sure(7, exit(0, 0)));
            assert_eq!(driver.over(IN_ORDER).1, EndKind::Unidentified);
            // The editor disappeared: nobody stopped anything there.
            let mut driver = Driver::running(restarts);
            let gone = driver.over(stopped(StopCause::EditorGone));
            assert_eq!(gone, (EndReason::EditorGone, EndKind::Unidentified));
        }
    }

    /// The end of a program whose exit code nobody knows is told as that, and the session does not
    /// take it for an ordinary end or an error. Where an exit code counts for nothing, it does not
    /// either.
    #[test]
    fn an_end_without_a_known_exit_code_is_no_ordinary_end_and_no_error() {
        let unknown = |start, restarts| Input::ExitUnknown {
            start: EditorStart(start),
            restarts,
        };
        let shown = |event| [Action::Notify(event)];
        let first = ExecutionGeneration::FIRST;
        let stop = || EditorEvent::Disconnecting;
        for restarts in EITHER {
            let ended = || {
                let mut driver = Driver::running(restarts);
                let told = driver.send(unknown(1, 0));
                assert_eq!(told, shown(Event::ExitUnknown { generation: first }));
                driver
            };
            // The editor ends its debug session after that, or atc does.
            let mut driver = ended();
            driver.send(about(1, stop()));
            let expected = (EndReason::Finished, EndKind::Unidentified);
            assert_eq!(driver.over(IN_ORDER), expected);
            assert_eq!(ended().over(IN_ORDER), expected);
            for force in [false, true] {
                let mut driver = ended();
                driver.send(Input::End { force });
                let expected = (EndReason::Requested, EndKind::EndedByCaller);
                assert_eq!(driver.over(IN_ORDER), expected);
            }

            // Once the program is being ended, that is what is told.
            for (end, expected) in [
                (
                    sure(1, stop()),
                    (EndReason::Finished, EndKind::StoppedInEditor),
                ),
                (
                    about(1, stop()),
                    (EndReason::Finished, EndKind::Unidentified),
                ),
                (
                    Input::End { force: false },
                    (EndReason::Requested, EndKind::EndedByCaller),
                ),
                (
                    Input::End { force: true },
                    (EndReason::Requested, EndKind::EndedByCaller),
                ),
            ] {
                let mut driver = Driver::running(restarts);
                driver.send(end);
                let told = driver.send(unknown(1, 0));
                assert_eq!(told, shown(Event::Stopped { generation: first }));
                assert_eq!(driver.over(IN_ORDER), expected);
            }

            // It never ran, or that is not the run that the editor means.
            let mut driver = Driver::attached(restarts);
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            driver.launch(&request);
            assert!(driver.send(unknown(1, 0)).is_empty());
            let mut driver = Driver::running(restarts);
            for (start, count) in [(7, 0), (1, 1)] {
                assert!(driver.send(unknown(start, count)).is_empty());
            }

            // After a Restart, only what is told of the last run counts, whenever the rest comes.
            for (code, kind) in [
                (0, EndKind::Finished),
                (5, EndKind::RuntimeError { exit_code: 5 }),
            ] {
                let mut driver = ended();
                let own = driver.again(restarts, 2);
                assert!(driver.send(unknown(1, 0)).is_empty(), "of the first run");
                driver.send(sure(driver.id.0, exit(own, code)));
                driver.send(about(driver.id.0, stop()));
                assert_eq!(driver.over(IN_ORDER), (EndReason::Finished, kind));

                let mut driver = Driver::running(restarts);
                driver.send(sure(1, exit(0, code)));
                let own = driver.again(restarts, 2);
                let generation = ExecutionGeneration(2);
                let told = driver.send(unknown(driver.id.0, own));
                assert_eq!(told, shown(Event::ExitUnknown { generation }));
                driver.send(about(driver.id.0, stop()));
                assert_eq!(driver.over(IN_ORDER).1, EndKind::Unidentified);
            }
        }
        // The adapter is being replaced: the end of its program is part of the Restart.
        let mut driver = Driver::replacing();
        driver.announce();
        assert!(driver.send(unknown(1, 0)).is_empty());
    }

    #[test]
    fn an_end_that_atc_asked_for_is_its_own_unless_the_program_had_ended() {
        let expected = (EndReason::Requested, EndKind::EndedByCaller);
        for restarts in EITHER {
            for force in [false, true] {
                // What the editor does then, it does for atc.
                let mut driver = Driver::running(restarts);
                driver.send(Input::End { force });
                driver.send(sure(1, EditorEvent::Disconnecting));
                driver.send(sure(1, exit(0, 0)));
                assert_eq!(driver.over(IN_ORDER), expected);
                // Also after a Stop that is still being carried out.
                let mut driver = Driver::running(restarts);
                driver.send(sure(1, EditorEvent::Disconnecting));
                driver.send(Input::End { force });
                assert_eq!(driver.over(IN_ORDER), expected);
                // Before any adapter.
                let mut driver = Driver::with(restarts);
                assert_eq!(end_of(&driver.send(Input::End { force })), expected);
            }
        }
    }

    /// A Restart goes on with the session, in the same adapter or in a new one: every later end is
    /// told as well as the first one, and nothing of an earlier run is left for it.
    #[test]
    fn after_restarts_the_last_run_alone_tells_how_the_session_ended() {
        for restarts in EITHER {
            for count in [1, 3] {
                for before in [None, Some(0), Some(7)] {
                    let after_restarts = || {
                        let mut driver = Driver::running(restarts);
                        let mut own = 0;
                        for generation in 2..=count + 1 {
                            if let Some(code) = before {
                                driver.send(sure(driver.id.0, exit(own, code)));
                            }
                            own = driver.again(restarts, generation);
                        }
                        (driver, own)
                    };
                    for (code, kind) in [
                        (0, EndKind::Finished),
                        (5, EndKind::RuntimeError { exit_code: 5 }),
                    ] {
                        let (mut driver, own) = after_restarts();
                        driver.send(sure(driver.id.0, exit(own, code)));
                        driver.send(about(driver.id.0, EditorEvent::Disconnecting));
                        assert_eq!(driver.over(IN_ORDER), (EndReason::Finished, kind));
                    }
                    let (mut driver, _) = after_restarts();
                    driver.send(sure(driver.id.0, EditorEvent::Disconnecting));
                    let stop = (EndReason::Finished, EndKind::StoppedInEditor);
                    assert_eq!(driver.over(IN_ORDER), stop);
                    // The code of the first run comes late, and nothing is known of the last one.
                    let (mut driver, _) = after_restarts();
                    driver.send(sure(1, exit(0, 9)));
                    driver.send(about(driver.id.0, EditorEvent::Disconnecting));
                    let unknown = (EndReason::Finished, EndKind::Unidentified);
                    assert_eq!(driver.over(IN_ORDER), unknown);
                }
            }
        }
    }

    #[test]
    fn the_end_of_a_run_that_is_restarted_is_not_the_end_of_the_session() {
        for restarts in EITHER {
            let own = u32::from(restarts == Restarts::WithinAdapter);
            let restarted = || {
                let mut driver = Driver::running(restarts);
                driver.send(sure(1, exit(0, 0)));
                driver.send(about(1, EditorEvent::RestartRequested { restarts: own }));
                driver
            };
            let mut driver = restarted();
            driver.send(Input::End { force: false });
            let asked = (EndReason::Requested, EndKind::EndedByCaller);
            assert_eq!(driver.over(IN_ORDER), asked);
            // The next run is not confirmed: what it was is not known, also after a Stop.
            let mut driver = restarted();
            driver.wait(Duration::from_secs(20));
            let unconfirmed = (EndReason::RestartNotConfirmed, EndKind::Unidentified);
            assert_eq!(driver.over(IN_ORDER), unconfirmed);
        }
        // An exit code that the editor already counts to the next run, which does not run yet.
        let mut driver = Driver::running(Restarts::WithinAdapter);
        driver.send(notice(EditorEvent::RestartRequested { restarts: 1 }));
        driver.send(sure(1, exit(1, 0)));
        driver.run(2);
        driver.send(notice(EditorEvent::Disconnecting));
        assert_eq!(driver.over(IN_ORDER).1, EndKind::Unidentified);
    }

    /// A failure is one only if it was told before the editor ended the adapter: VS Code also says
    /// that its debug session did not start when the user stopped it during the start.
    #[test]
    fn a_failure_after_a_stop_is_no_evidence_that_the_start_failed() {
        let stop = EditorEvent::Disconnecting;
        for restarts in EITHER {
            for on_its_way in [false, true] {
                for message in ["cancelled", ""] {
                    let starting = || {
                        let mut driver = Driver::attached(restarts);
                        if on_its_way {
                            driver.send(asks(driver.request(1)));
                        }
                        driver
                    };
                    for (notices, kind) in [
                        (
                            [about(1, start_failed(message)), sure(1, stop.clone())],
                            EndKind::StartFailed,
                        ),
                        (
                            [sure(1, stop.clone()), about(1, start_failed(message))],
                            EndKind::StoppedInEditor,
                        ),
                        (
                            [about(1, stop.clone()), about(1, start_failed(message))],
                            EndKind::Unidentified,
                        ),
                    ] {
                        let mut driver = starting();
                        for notice in notices {
                            driver.send(notice);
                        }
                        let (reason, found) = driver.over(IN_ORDER);
                        assert_eq!(found, kind, "{on_its_way} {message:?} {reason:?}");
                        // What is shown is as before.
                        if !message.is_empty() {
                            assert_eq!(reason, EndReason::LaunchFailed(message.into()));
                        }
                    }
                }
            }

            // The launch hook, before and after a Stop.
            for (marked, after_stop) in [
                (sure as fn(_, _) -> _, EndKind::StoppedInEditor),
                (about, EndKind::Unidentified),
            ] {
                let mut driver = Driver::attached(restarts);
                let request = driver.request(1);
                driver.send(asks(request.clone()));
                driver.fail(&request, "no such file");
                driver.send(marked(1, stop.clone()));
                let failed = EndReason::LaunchFailed("no such file".into());
                assert_eq!(
                    driver.over(IN_ORDER),
                    (failed.clone(), EndKind::StartFailed)
                );

                let mut driver = Driver::attached(restarts);
                let request = driver.request(1);
                driver.send(asks(request.clone()));
                driver.send(marked(1, stop.clone()));
                driver.fail(&request, "ended");
                assert_eq!(driver.over(IN_ORDER), (EndReason::Finished, after_stop));

                // It was allowed to run: the hook had not seen that yet.
                let mut driver = Driver::attached(restarts);
                let request = driver.run(1);
                driver.send(marked(1, stop.clone()));
                driver.fail(&request, "no such file");
                assert_eq!(driver.over(IN_ORDER), (failed, after_stop));

                // The editor had said before the Stop that it failed. The hook only follows.
                let mut driver = Driver::attached(restarts);
                let request = driver.run(1);
                driver.send(about(1, start_failed("")));
                driver.send(marked(1, stop.clone()));
                driver.fail(&request, "no such file");
                assert_eq!(driver.over(IN_ORDER).1, EndKind::StartFailed);

                // The host started no adapter.
                let nothing = || {
                    Some(AdapterEnd::NotStarted {
                        message: "no debugger".into(),
                    })
                };
                let reason = EndReason::AdapterNotStarted(Some("no debugger".into()));
                let mut driver = Driver::attached(restarts);
                let failed = (reason.clone(), EndKind::StartFailed);
                assert_eq!(driver.over(nothing()), failed);
                let mut driver = Driver::attached(restarts);
                driver.send(marked(1, stop.clone()));
                assert_eq!(driver.over(nothing()), (reason, after_stop));
            }
        }
    }

    /// The owner passes a Stop on first, then what it read with it, and the notice of the Stop last.
    /// A failure in between can have come before the Stop or of it, so it is no evidence of either,
    /// unless it is known that the launch had failed or the program had ended before.
    #[test]
    fn a_failure_read_together_with_a_stop_is_one_only_if_it_is_known_to_be_first() {
        let stop = EditorEvent::Disconnecting;
        let marks: [(fn(_, _) -> _, bool, EndKind); 3] = [
            (sure, false, EndKind::Unidentified),
            (about, false, EndKind::Unidentified),
            (about, true, EndKind::StartFailed),
        ];
        for (marked, after_end, kind) in marks {
            for restarts in EITHER {
                // Before the program is created, when it is, and once it was allowed to run.
                for step in 0..3 {
                    let mut driver = Driver::attached(restarts);
                    let request = if step == 2 {
                        driver.run(1)
                    } else {
                        let request = driver.request(1);
                        driver.send(asks(request.clone()));
                        request
                    };
                    if step == 1 {
                        driver.launch(&request);
                    }
                    driver.send(stop_read_of(1, after_end));
                    driver.fail(&request, "no such file");
                    driver.send(marked(1, stop.clone()));
                    // What is shown is as before.
                    let failed = EndReason::LaunchFailed("no such file".into());
                    assert_eq!(driver.over(IN_ORDER), (failed, kind), "step {step}");
                }

                // The host started no adapter, and its end is handled before the notice.
                let mut driver = Driver::attached(restarts);
                driver.send(stop_read_of(1, after_end));
                let nothing = Some(AdapterEnd::NotStarted {
                    message: "no debugger".into(),
                });
                let reason = EndReason::AdapterNotStarted(Some("no debugger".into()));
                assert_eq!(driver.over(nothing), (reason, kind));

                // A failure that was read before the Stop came first.
                let mut driver = Driver::attached(restarts);
                let request = driver.request(1);
                driver.send(asks(request.clone()));
                driver.fail(&request, "no such file");
                driver.send(stop_read_of(1, after_end));
                driver.send(marked(1, stop.clone()));
                assert_eq!(driver.over(IN_ORDER).1, EndKind::StartFailed);

                // Without a failure, the notice alone tells what the end was.
                let mut driver = Driver::attached(restarts);
                driver.send(asks(driver.request(1)));
                driver.send(stop_read_of(1, after_end));
                driver.send(sure(1, stop.clone()));
                let stopped = (EndReason::Finished, EndKind::StoppedInEditor);
                assert_eq!(driver.over(IN_ORDER), stopped);
            }

            // After a Restart: the run before it is not confirmed to have ended.
            let mut driver = Driver::between();
            driver.next_adapter();
            driver.hold(2);
            driver.send(stop_read_of(2, after_end));
            driver.settle(1, Settled::Never("it still runs".into()));
            driver.send(marked(2, stop.clone()));
            let (reason, found) = driver.over(IN_ORDER);
            assert!(matches!(reason, EndReason::LaunchFailed(_)), "{reason:?}");
            assert_eq!(found, kind);

            // The Stop of another adapter says nothing about the failure of the current one.
            let mut driver = Driver::attached(Restarts::NewAdapter);
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            driver.send(stop_read_of(7, after_end));
            driver.fail(&request, "no such file");
            assert_eq!(driver.over(IN_ORDER).1, EndKind::StartFailed);
        }
    }

    /// Nothing ran, and nothing tells why: that is no failure of the start by itself.
    #[test]
    fn an_end_before_the_program_ran_is_a_failure_only_with_evidence() {
        for restarts in EITHER {
            for (notice, kind) in [
                (
                    Some(sure(1, EditorEvent::Disconnecting)),
                    EndKind::StoppedInEditor,
                ),
                (
                    Some(about(1, EditorEvent::Disconnecting)),
                    EndKind::Unidentified,
                ),
                (Some(about(1, EditorEvent::Ended)), EndKind::Unidentified),
                (None, EndKind::Unidentified),
            ] {
                let mut driver = Driver::attached(restarts);
                if let Some(notice) = notice.clone() {
                    driver.send(notice);
                }
                let text = "the debug session ended before the program ran";
                let ended = (EndReason::LaunchFailed(text.into()), kind);
                assert_eq!(driver.over(IN_ORDER), ended);

                // Before the host registered, claimed or not.
                for claimed in [false, true] {
                    let mut driver = Driver::with(restarts);
                    if claimed {
                        driver.send(Input::Claimed);
                    }
                    let Some(notice) = notice.clone() else {
                        continue;
                    };
                    let ended = end_of(&driver.send(notice));
                    assert_eq!(ended, (EndReason::AdapterNotStarted(None), kind));
                }
            }
            for message in ["no window", ""] {
                let mut driver = Driver::with(restarts);
                driver.send(Input::Claimed);
                let (_, kind) = end_of(&driver.send(about(0, start_failed(message))));
                assert_eq!(kind, EndKind::StartFailed);
            }
        }

        // The next adapter of a Restart, whose host never came.
        for (notices, kind) in [
            (vec![about(2, EditorEvent::Ended)], EndKind::Unidentified),
            (
                vec![about(2, start_failed("no host"))],
                EndKind::StartFailed,
            ),
            (
                vec![
                    sure(2, EditorEvent::Disconnecting),
                    about(2, EditorEvent::Ended),
                ],
                EndKind::StoppedInEditor,
            ),
            (
                vec![
                    sure(2, EditorEvent::Disconnecting),
                    about(2, start_failed("no host")),
                ],
                EndKind::StoppedInEditor,
            ),
            (
                vec![
                    about(2, EditorEvent::Disconnecting),
                    about(2, start_failed("no host")),
                ],
                EndKind::Unidentified,
            ),
        ] {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            let mut actions = Vec::new();
            for notice in notices {
                actions = driver.send(notice);
            }
            assert_eq!(end_of(&actions).1, kind);
        }
        // Its host came after the Stop.
        for (marked, kind) in [
            (sure as fn(_, _) -> _, EndKind::StoppedInEditor),
            (about, EndKind::Unidentified),
        ] {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver.send(marked(2, EditorEvent::Disconnecting));
            driver.next_adapter();
            driver.send(asks(driver.request(2)));
            assert_eq!(driver.over(IN_ORDER), (EndReason::Finished, kind));
        }
    }

    /// How often `actions` tell that the user stopped it in the editor.
    fn stops(actions: &[Action]) -> usize {
        (actions.iter())
            .filter(|action| matches!(action, Action::Notify(Event::StoppedInEditor)))
            .count()
    }

    /// The caller hears of a Stop at once, and only of one that nothing came before. How the session
    /// ends does not depend on that.
    #[test]
    fn a_certain_stop_is_told_when_it_is_read() {
        let stop = EditorEvent::Disconnecting;
        for restarts in EITHER {
            type Start = fn(Restarts) -> Driver;
            let starts: [Start; 4] = [
                // It asked for no run yet, its program is prepared, it is created, and it runs.
                Driver::attached,
                |restarts| {
                    let mut driver = Driver::attached(restarts);
                    driver.send(asks(driver.request(1)));
                    driver
                },
                |restarts| {
                    let mut driver = Driver::attached(restarts);
                    let request = driver.request(1);
                    driver.send(asks(request.clone()));
                    driver.launch(&request);
                    driver
                },
                Driver::running,
            ];
            for (step, start) in starts.into_iter().enumerate() {
                // The owner passes the Stop on before the notice of it. That tells nothing yet.
                for read_first in [false, true] {
                    let mut driver = start(restarts);
                    if read_first {
                        assert_eq!(stops(&driver.send(stop_read())), 0);
                    }
                    assert_eq!(stops(&driver.send(sure(1, stop.clone()))), 1, "step {step}");
                    // Neither again, nor for what the debugger reports about it, nor at the end.
                    for later in [
                        sure(1, stop.clone()),
                        sure(1, exit(0, 0)),
                        about(1, start_failed("cancelled")),
                        about(1, EditorEvent::Ended),
                        Input::Tick,
                    ] {
                        assert_eq!(stops(&driver.send(later)), 0, "step {step}");
                    }
                    let actions = driver.finish_adapter(1, IN_ORDER);
                    assert_eq!(stops(&actions), 0);
                    assert_eq!(end_of(&actions).1, EndKind::StoppedInEditor);
                }

                // Nobody knows that it was the user, or it is not the end of this adapter.
                for unknown in [
                    vec![about(1, stop.clone())],
                    vec![about(1, stop.clone()), sure(1, stop.clone())],
                    vec![sure(1, EditorEvent::Ended)],
                    vec![sure(7, stop.clone())],
                    // It failed to start before that.
                    vec![about(1, start_failed("no gdb")), sure(1, stop.clone())],
                    // atc ends it, or did.
                    vec![Input::End { force: false }, sure(1, stop.clone())],
                    vec![Input::End { force: true }, sure(1, stop.clone())],
                ] {
                    let mut driver = start(restarts);
                    for input in unknown.clone() {
                        assert_eq!(stops(&driver.send(input)), 0, "step {step}: {unknown:?}");
                    }
                }
            }

            // The program had ended by itself. An exit code that is not certain does not tell that.
            for (exited, count) in [
                (sure(1, exit(0, 0)), 0),
                (sure(1, exit(0, 3)), 0),
                (about(1, exit(0, 0)), 1),
            ] {
                let mut driver = Driver::running(restarts);
                assert_eq!(stops(&driver.send(exited)), 0);
                assert_eq!(stops(&driver.send(sure(1, stop.clone()))), count);
                let is_stop = driver.over(IN_ORDER).1 == EndKind::StoppedInEditor;
                assert_eq!(is_stop, count == 1);
            }

            // The run had failed.
            let mut driver = Driver::attached(restarts);
            let request = driver.request(1);
            driver.send(asks(request.clone()));
            driver.fail(&request, "no such file");
            assert_eq!(stops(&driver.send(sure(1, stop.clone()))), 0);

            // After a Restart it is told for the last run, whatever the ones before it did.
            for before in [None, Some(0), Some(7)] {
                let mut driver = Driver::running(restarts);
                if let Some(code) = before {
                    driver.send(sure(1, exit(0, code)));
                }
                driver.again(restarts, 2);
                let last = driver.id.0;
                assert_eq!(stops(&driver.send(sure(last, stop.clone()))), 1);
                assert_eq!(driver.over(IN_ORDER).1, EndKind::StoppedInEditor);
            }
        }
    }

    /// With a new adapter for each Restart, the user can still restart what they stopped, and stop it
    /// again.
    #[test]
    fn a_stop_is_told_once_for_each_adapter() {
        let stop = |start| sure(start, EditorEvent::Disconnecting);
        // The editor ends the old adapter for the Restart: that is no Stop.
        let mut driver = Driver::replacing();
        driver.announce();
        assert_eq!(stops(&driver.send(stop(1))), 0);

        let mut driver = Driver::replacing();
        assert_eq!(stops(&driver.send(stop(1))), 1);
        driver.restart(2);
        assert_eq!(stops(&driver.send(stop(1))), 0, "it is not the current one");
        assert_eq!(stops(&driver.send(stop(2))), 1);
        assert_eq!(stops(&driver.send(stop(2))), 0);
        assert_eq!(driver.over(IN_ORDER).1, EndKind::StoppedInEditor);

        // The next adapter is stopped before its host is seen: told when that is, or when the editor
        // says that it never will be.
        let between = || {
            let mut driver = Driver::replacing();
            driver.announce();
            driver.finish_adapter(1, IN_ORDER);
            driver
        };
        for (marked, count) in [(sure as fn(_, _) -> _, 1), (about, 0)] {
            let mut driver = between();
            let kept = driver.send(marked(2, EditorEvent::Disconnecting));
            assert_eq!(stops(&kept), 0);
            assert_eq!(stops(&driver.next_adapter()), count);
            assert_eq!(stops(&driver.send(stop(2))), 0);

            for last in [EditorEvent::Ended, start_failed("cancelled")] {
                let mut driver = between();
                driver.send(marked(2, EditorEvent::Disconnecting));
                let actions = driver.send(about(2, last));
                assert_eq!(stops(&actions), count);
                let is_stop = end_of(&actions).1 == EndKind::StoppedInEditor;
                assert_eq!(is_stop, count == 1);
            }
        }
    }

    /// The editor ends its debug session before the host of its first adapter is seen.
    #[test]
    fn a_stop_before_any_adapter_is_told_with_the_end() {
        for restarts in EITHER {
            for claimed in [false, true] {
                for (notice, count) in [
                    (sure(1, EditorEvent::Disconnecting), 1),
                    (about(1, EditorEvent::Disconnecting), 0),
                    (sure(1, EditorEvent::Ended), 0),
                    (sure(1, start_failed("no gdb")), 0),
                ] {
                    let mut driver = Driver::with(restarts);
                    if claimed {
                        driver.send(Input::Claimed);
                    }
                    let actions = driver.send(notice);
                    assert_eq!(stops(&actions), count);
                    let kind = end_of(&actions).1;
                    assert_eq!(kind == EndKind::StoppedInEditor, count == 1);
                    if count == 1 {
                        assert_eq!(actions[0], Action::Notify(Event::StoppedInEditor));
                    }
                }
            }
        }
    }

    #[test]
    fn what_did_not_start_in_time_or_was_refused_failed_to_start() {
        for restarts in EITHER {
            let ends = |driver: &mut Driver, seconds| {
                let actions = driver.wait(Duration::from_secs(seconds));
                end_of(&actions)
            };
            let mut driver = Driver::with(restarts);
            let ended = (EndReason::NotClaimed, EndKind::StartFailed);
            assert_eq!(ends(&mut driver, 15), ended);
            let mut driver = Driver::with(restarts);
            driver.send(Input::Refused("unsaved".into()));
            let ended = (EndReason::Rejected("unsaved".into()), EndKind::StartFailed);
            assert_eq!(ends(&mut driver, 2), ended);
            let mut driver = Driver::with(restarts);
            driver.send(Input::Claimed);
            let ended = (EndReason::AdapterNotStarted(None), EndKind::StartFailed);
            assert_eq!(ends(&mut driver, 30), ended);

            let mut driver = Driver::attached(restarts);
            driver.send(asks(driver.request(1)));
            driver.wait(Duration::from_secs(60));
            driver.send(sure(1, EditorEvent::Disconnecting));
            assert_eq!(driver.over(IN_ORDER).1, EndKind::StartFailed);
            let mut driver = Driver::attached(restarts);
            driver.send(asks(driver.request(1)));
            driver.send(Input::PreparationFailed {
                generation: ExecutionGeneration::FIRST,
                message: "no pipe".into(),
            });
            assert_eq!(driver.over(IN_ORDER).1, EndKind::StartFailed);

            // The Stop is carried out without the editor when that takes too long.
            let mut driver = Driver::running(restarts);
            driver.send(sure(1, EditorEvent::Disconnecting));
            driver.wait(Duration::from_secs(10));
            let ended = (EndReason::Finished, EndKind::StoppedInEditor);
            assert_eq!(ends(&mut driver, 15), ended);
        }
    }

    #[test]
    fn a_debugger_that_failed_tells_nothing_about_the_program() {
        for restarts in EITHER {
            for before in [None, Some(exit(0, 0)), Some(EditorEvent::Disconnecting)] {
                for end in [CRASHED, None, stopped(StopCause::OwnerGone)] {
                    let mut driver = Driver::running(restarts);
                    if let Some(event) = before.clone() {
                        driver.send(sure(1, event));
                    }
                    let (reason, kind) = driver.over(end);
                    assert!(reason.is_failure(), "{reason:?}");
                    assert_eq!(kind, EndKind::Unidentified, "{reason:?}");
                }
            }
            let mut driver = Driver::running(restarts);
            driver.send(Input::Failed("the files are gone".into()));
            assert_eq!(driver.over(IN_ORDER).1, EndKind::Unidentified);
        }
    }
}
