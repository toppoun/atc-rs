//! The state of one debug session, without any I/O.
//!
//! The owner feeds [`Input`]s in and carries out the returned [`Action`]s. Every decision
//! about which adapter and which execution generation is current is made here. Whether the
//! debugged program is running or stopped is not part of this state: the adapter knows.
//!
//! An execution generation ends twice. It *expires* here as soon as the next one is
//! requested, and from then on its notices are ignored. That its processes are gone is
//! established separately, when the adapter host reports on the whole adapter.

use std::time::{Duration, Instant};

use super::bridge::{AdapterEnd, EditorNotice, GenerationRequest, StopCause};
use super::types::{AdapterInstanceId, EndReason, Event, ExecutionGeneration, Nonce};

/// How often one session can start its program. Bounds the files of a session.
const MAX_GENERATIONS: u32 = 1000;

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
    AdapterStarted {
        adapter: AdapterInstanceId,
        nonce: Nonce,
    },
    /// The host of this adapter released its lock. `end` is what it reported, if it did.
    AdapterFinished {
        adapter: AdapterInstanceId,
        end: Option<AdapterEnd>,
    },
    GenerationRequested(GenerationRequest),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    /// Create the streams of this generation and answer the request.
    Prepare(GenerationRequest),
    /// Answer the request with a refusal.
    Refuse {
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
    Finish(EndReason),
}

#[derive(Debug)]
enum Stage {
    Requested { until: Instant },
    Claimed { until: Instant },
    Attached(Adapter),
    Finished,
}

#[derive(Debug)]
struct Adapter {
    id: AdapterInstanceId,
    nonce: Nonce,
}

#[derive(Debug)]
struct Generation {
    id: ExecutionGeneration,
    nonce: Nonce,
    stage: GenerationStage,
    /// Why the hook gave up on it. It can do that even after it was allowed to run.
    failure: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum GenerationStage {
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

#[derive(Debug)]
struct Ending {
    /// [`EndReason::Finished`] is only assumed here: the editor disconnected, but the adapter
    /// has not ended. [`Session::ended`] decides.
    reason: EndReason,
    /// When to end without the editor. `None` once that happened: this session has then given
    /// up its owner lock on purpose.
    force_at: Option<Instant>,
    report_by: Option<Instant>,
}

#[derive(Debug)]
pub(super) struct Session {
    limits: Limits,
    stage: Stage,
    refusal: Option<String>,
    /// Why the editor did not start its debug session.
    start_failure: Option<String>,
    generation: Option<Generation>,
    restart_by: Option<Instant>,
    disconnect_by: Option<Instant>,
    ending: Option<Ending>,
}

impl Session {
    /// The state right after the request was published.
    pub(super) fn new(limits: Limits, now: Instant) -> Self {
        Self {
            stage: Stage::Requested {
                until: now + limits.claim,
            },
            limits,
            refusal: None,
            start_failure: None,
            generation: None,
            restart_by: None,
            disconnect_by: None,
            ending: None,
        }
    }

    /// The generation whose streams should be watched for their first writer.
    pub(super) fn connecting(&self) -> Option<ExecutionGeneration> {
        let generation = self.generation.as_ref()?;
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
        let generation = self.generation.as_ref()?;
        Some((generation.id, generation.stage != GenerationStage::Active))
    }

    pub(super) fn next_generation(&self) -> ExecutionGeneration {
        self.generation
            .as_ref()
            .map_or(ExecutionGeneration::FIRST, |generation| {
                generation.id.next()
            })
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
            Input::AdapterStarted { adapter, nonce } => {
                // An adapter that handles Restart itself lives as long as the editor's debug
                // session, so a session has one. Another one is never answered; the owner
                // still waits for its host when it cleans up.
                if !matches!(self.stage, Stage::Attached(_)) {
                    self.stage = Stage::Attached(Adapter { id: adapter, nonce });
                }
            }
            Input::AdapterFinished { adapter, end } => {
                if matches!(&self.stage, Stage::Attached(current) if current.id == adapter) {
                    self.adapter_finished(end, &mut actions);
                }
            }
            Input::GenerationRequested(request) => self.requested(request, now, &mut actions),
            Input::PreparationFailed {
                generation,
                message,
            } => {
                if self.is_current(generation) {
                    self.end(EndReason::LaunchFailed(message), now, &mut actions);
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
                // it saw the permission.
                if let Some(current) = self.current_with(generation, &nonce)
                    && current.failure.is_none()
                {
                    current.failure = Some(message.clone());
                    self.end(EndReason::LaunchFailed(message), now, &mut actions);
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
            Input::ProgramLost { restarts } => {
                let generation = ExecutionGeneration(restarts.saturating_add(1));
                // While the session ends, the adapter may lose a program that is ended.
                if self.is_current(generation) && self.disconnect_by.is_none() {
                    let reason = "it lost the connection to the program";
                    self.end(EndReason::AdapterFailed(reason.into()), now, &mut actions);
                }
            }
            Input::Unguarded { generation, nonce } => {
                if self.current_with(generation, &nonce).is_some() {
                    let reason = "the guard of the program disappeared, so the program was ended";
                    self.end(EndReason::Failed(reason.into()), now, &mut actions);
                }
            }
            Input::End { force } => {
                self.end(EndReason::Requested, now, &mut actions);
                if force {
                    self.force(now, &mut actions);
                }
            }
            Input::Failed(message) => self.end(EndReason::Failed(message), now, &mut actions),
            Input::Tick => self.tick(now, &mut actions),
        }
        actions
    }

    /// The current generation, if it is this one and was requested with this nonce.
    fn current_with(
        &mut self,
        generation: ExecutionGeneration,
        nonce: &Nonce,
    ) -> Option<&mut Generation> {
        self.generation
            .as_mut()
            .filter(|current| current.id == generation && current.nonce == *nonce)
    }

    /// Lets the created program run if nothing is missing any more.
    fn proceed(&mut self, actions: &mut Vec<Action>) {
        if self.ending.is_none()
            && let Some(current) = &mut self.generation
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
        self.generation
            .as_ref()
            .is_some_and(|current| current.id == generation)
    }

    fn notice(&mut self, notice: EditorNotice, now: Instant, actions: &mut Vec<Action>) {
        match notice {
            EditorNotice::StartFailed { message } => {
                let message = Some(message).filter(|message| !message.is_empty());
                if matches!(self.stage, Stage::Attached(_)) {
                    // The end of the adapter tells more. It has to end now.
                    self.start_failure = message;
                    self.disconnect_by
                        .get_or_insert(now + self.limits.disconnect);
                } else {
                    self.end(EndReason::AdapterNotStarted(message), now, actions);
                }
            }
            EditorNotice::RestartRequested { restarts } => {
                // The hook's request is the confirmation. It may already have arrived.
                let expected = ExecutionGeneration(restarts.saturating_add(1));
                let arrived = self
                    .generation
                    .as_ref()
                    .is_some_and(|current| current.id >= expected);
                if !arrived && self.ending.is_none() {
                    self.restart_by = Some(now + self.limits.restart);
                }
            }
            EditorNotice::Exited {
                restarts,
                exit_code,
            } => {
                let generation = ExecutionGeneration(restarts.saturating_add(1));
                let ran = matches!(&self.generation, Some(current)
                    if current.id == generation && current.stage == GenerationStage::Active);
                if ran {
                    // A program that is ended by the debugger reports the signal that did it.
                    let stopped = self.ending.is_some() || self.disconnect_by.is_some();
                    actions.push(Action::Notify(if stopped {
                        Event::Stopped { generation }
                    } else {
                        Event::Exited {
                            generation,
                            exit_code,
                        }
                    }));
                }
            }
            EditorNotice::Disconnecting | EditorNotice::Ended => {
                if !matches!(self.stage, Stage::Attached(_)) {
                    // Nothing was started, so there is no adapter to wait for.
                    self.end(EndReason::AdapterNotStarted(None), now, actions);
                } else {
                    // This can follow a Stop, the end of the program, and the failure of the
                    // adapter. What it was is decided when the adapter has ended.
                    self.disconnect_by
                        .get_or_insert(now + self.limits.disconnect);
                }
            }
        }
    }

    fn requested(&mut self, request: GenerationRequest, now: Instant, actions: &mut Vec<Action>) {
        let refuse = |message: &str| Action::Refuse {
            request: request.clone(),
            message: message.into(),
        };
        let known_adapter = matches!(&self.stage, Stage::Attached(adapter)
            if adapter.id == request.adapter && adapter.nonce == request.adapter_nonce);
        if !known_adapter || request.generation != self.next_generation() {
            actions.push(refuse("the request does not belong to this debug session"));
            return;
        }
        if self.ending.is_some() {
            actions.push(refuse("the debug session is ending"));
            return;
        }
        if request.generation.0 > MAX_GENERATIONS {
            actions.push(refuse("the program was restarted too often"));
            self.end(
                EndReason::LaunchFailed("the program was restarted too often".into()),
                now,
                actions,
            );
            return;
        }
        self.expire(actions);
        self.restart_by = None;
        self.generation = Some(Generation {
            id: request.generation,
            nonce: request.nonce.clone(),
            stage: GenerationStage::Prepared {
                until: now + self.limits.launch,
            },
            failure: None,
        });
        actions.push(Action::Prepare(request));
    }

    fn launched(
        &mut self,
        generation: ExecutionGeneration,
        nonce: Nonce,
        pid: i32,
        now: Instant,
        actions: &mut Vec<Action>,
    ) {
        let ending = self.ending.is_some();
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
        if ending {
            actions.push(Action::Deny {
                generation,
                nonce,
                message: "the debug session is ending".into(),
            });
        }
    }

    fn adapter_finished(&mut self, end: Option<AdapterEnd>, actions: &mut Vec<Action>) {
        let reason = self.ended(end);
        self.finish(reason, actions);
    }

    /// Why the session ended, now that its adapter did or that nobody waits for it any more.
    /// What ended it first stays the reason.
    fn ended(&self, end: Option<AdapterEnd>) -> EndReason {
        const OWNER_GONE: Option<AdapterEnd> = Some(AdapterEnd::Stopped {
            cause: StopCause::OwnerGone,
        });

        match &self.ending {
            Some(ending) if ending.reason != EndReason::Finished => ending.reason.clone(),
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
    fn outcome(&self, end: Option<AdapterEnd>) -> EndReason {
        let generation = self.generation.as_ref();
        if let Some(message) = generation.and_then(|current| current.failure.clone()) {
            return EndReason::LaunchFailed(message);
        }
        let mut editor_gone = false;
        match end {
            None => return EndReason::HostLost,
            Some(AdapterEnd::NotStarted { message }) => {
                return EndReason::AdapterNotStarted(Some(message));
            }
            Some(AdapterEnd::Signalled { signal }) => {
                return EndReason::AdapterFailed(format!(
                    "it ended unexpectedly (signal {signal})"
                ));
            }
            Some(AdapterEnd::Exited { code }) if code != 0 => {
                return EndReason::AdapterFailed(format!(
                    "it ended unexpectedly (exit code {code})"
                ));
            }
            Some(AdapterEnd::Unwatched { message }) => {
                return EndReason::AdapterFailed(format!("it could not be watched: {message}"));
            }
            Some(AdapterEnd::Stopped {
                cause: StopCause::OwnerGone,
            }) => return EndReason::Failed("the session lost its lock".into()),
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
            return EndReason::LaunchFailed(
                self.start_failure
                    .clone()
                    .unwrap_or_else(|| "the debug session ended before the program ran".into()),
            );
        }
        if self.restart_by.is_some() {
            return EndReason::RestartNotConfirmed;
        }
        if editor_gone && self.disconnect_by.is_none() {
            return EndReason::EditorGone;
        }
        EndReason::Finished
    }

    /// Starts to end the session. The first reason is kept.
    fn end(&mut self, reason: EndReason, now: Instant, actions: &mut Vec<Action>) {
        if self.ending.is_some() {
            return;
        }
        self.restart_by = None;
        actions.push(Action::AskEditorToStop);
        if let Some(current) = &self.generation
            && let GenerationStage::Created { .. } = current.stage
        {
            actions.push(Action::Deny {
                generation: current.id,
                nonce: current.nonce.clone(),
                message: reason.to_string(),
            });
        }
        if matches!(self.stage, Stage::Attached(_)) {
            self.ending = Some(Ending {
                reason,
                force_at: Some(now + self.limits.stop),
                report_by: None,
            });
            actions.push(Action::Notify(Event::Stopping));
        } else {
            // No adapter exists. A host that starts later finds the owner lock released.
            self.finish(reason, actions);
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

    fn finish(&mut self, reason: EndReason, actions: &mut Vec<Action>) {
        self.expire(actions);
        self.stage = Stage::Finished;
        actions.push(Action::ReleaseOwnership);
        actions.push(Action::Finish(reason));
    }

    fn expire(&mut self, actions: &mut Vec<Action>) {
        if let Some(generation) = &self.generation {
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
                let reason = self.ended(STOPPED_ON_REQUEST);
                self.finish(reason, actions);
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
                return self.end(reason, now, actions);
            }
            Stage::Claimed { until } if passed(Some(*until)) => {
                return self.end(EndReason::AdapterNotStarted(None), now, actions);
            }
            _ => {}
        }
        if passed(self.disconnect_by) {
            // The editor gave up on the adapter; only the host can still end it.
            let reason = self.outcome(STOPPED_ON_REQUEST);
            self.end(reason, now, actions);
            return self.force(now, actions);
        }
        if passed(self.restart_by) {
            return self.end(EndReason::RestartNotConfirmed, now, actions);
        }
        let reason = match self.generation.as_ref().map(|current| &current.stage) {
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
        self.end(EndReason::LaunchFailed(reason.into()), now, actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Driver {
        session: Session,
        now: Instant,
        adapter: Nonce,
    }

    impl Driver {
        fn new() -> Self {
            let now = Instant::now();
            Self {
                session: Session::new(Limits::default(), now),
                now,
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
            });
        }

        fn request(&self, generation: u32) -> GenerationRequest {
            GenerationRequest {
                session: Nonce::random().unwrap(),
                adapter: AdapterInstanceId(1),
                adapter_nonce: self.adapter.clone(),
                generation: ExecutionGeneration(generation),
                nonce: Nonce::random().unwrap(),
            }
        }

        /// Takes a generation from its request to a running program.
        fn run(&mut self, generation: u32) -> GenerationRequest {
            let request = self.request(generation);
            let actions = self.send(Input::GenerationRequested(request.clone()));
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
            Action::Finish(reason) => Some(reason),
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
        driver.send(Input::GenerationRequested(request.clone()));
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
        driver.send(Input::Notice(EditorNotice::Disconnecting));
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&EndReason::Finished));
    }

    #[test]
    fn restart_keeps_the_adapter_and_expires_the_old_generation_first() {
        let mut driver = Driver::new();
        driver.attach();
        let first = driver.run(1);
        assert!(
            driver
                .send(Input::Notice(EditorNotice::RestartRequested {
                    restarts: 1
                }))
                .is_empty()
        );
        let second = driver.request(2);
        assert_eq!(
            driver.send(Input::GenerationRequested(second.clone())),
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
                .send(Input::Notice(EditorNotice::Exited {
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
            driver.send(Input::Notice(EditorNotice::Exited {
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
        driver.send(Input::Notice(EditorNotice::RestartRequested {
            restarts: 1,
        }));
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
        driver.send(Input::Notice(EditorNotice::RestartRequested {
            restarts: 1,
        }));
        assert!(driver.wait(Duration::from_secs(3600)).is_empty());
    }

    #[test]
    fn requests_of_another_adapter_or_number_are_refused() {
        let mut driver = Driver::new();
        // Nothing is answered before an adapter is known.
        let early = driver.request(1);
        assert!(matches!(
            driver.send(Input::GenerationRequested(early))[..],
            [Action::Refuse { .. }]
        ));
        driver.attach();
        let mut foreign = driver.request(1);
        foreign.adapter_nonce = Nonce::random().unwrap();
        let mut other_adapter = driver.request(1);
        other_adapter.adapter = AdapterInstanceId(2);
        for request in [
            foreign,
            other_adapter,
            driver.request(2),
            driver.request(MAX_GENERATIONS + 1),
        ] {
            assert!(matches!(
                driver.send(Input::GenerationRequested(request))[..],
                [Action::Refuse { .. }]
            ));
        }
        driver.run(1);
        let repeated = driver.request(1);
        assert!(matches!(
            driver.send(Input::GenerationRequested(repeated))[..],
            [Action::Refuse { .. }]
        ));
    }

    #[test]
    fn another_adapter_does_not_replace_the_current_one() {
        let mut driver = Driver::new();
        driver.attach();
        driver.send(Input::AdapterStarted {
            adapter: AdapterInstanceId(2),
            nonce: Nonce::random().unwrap(),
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
        driver.send(Input::Notice(EditorNotice::Disconnecting));
        driver.send(Input::Notice(EditorNotice::Ended));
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
            driver.send(Input::Notice(EditorNotice::Disconnecting));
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
            driver.send(Input::Notice(EditorNotice::Ended));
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
        driver.send(Input::GenerationRequested(request.clone()));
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
            driver.send(Input::GenerationRequested(next))[..],
            [Action::Refuse { .. }]
        ));
    }

    #[test]
    fn missing_streams_and_failed_launches_end_the_session() {
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(Input::GenerationRequested(request.clone()));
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
        driver.send(Input::GenerationRequested(request.clone()));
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
        driver.send(Input::GenerationRequested(request.clone()));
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
        driver.send(Input::GenerationRequested(request));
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
                &[EditorNotice::Disconnecting],
                &[EditorNotice::Disconnecting, EditorNotice::Ended],
            ] {
                let mut driver = Driver::new();
                driver.attach();
                driver.run(1);
                for notice in notices {
                    assert!(driver.send(Input::Notice(notice.clone())).is_empty());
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
            assert!(driver.send(Input::GenerationRequested(request)).is_empty());
        }
    }

    #[test]
    fn a_session_whose_program_never_ran_is_a_failure_with_a_reason() {
        // Before the first request, and while the program is prepared or created.
        for steps in 0..3 {
            let mut driver = Driver::new();
            driver.attach();
            let request = driver.request(1);
            if steps > 0 {
                driver.send(Input::GenerationRequested(request.clone()));
            }
            if steps > 1 {
                driver.launch(&request);
            }
            driver.send(Input::Notice(EditorNotice::Disconnecting));
            assert!(matches!(
                reason(&driver.finish(IN_ORDER)),
                Some(EndReason::LaunchFailed(message)) if message.contains("before the program ran")
            ));
        }

        // What the host says wins over what the editor makes of it, in both orders.
        let not_started = || {
            Some(AdapterEnd::NotStarted {
                message: "no lldb-dap".into(),
            })
        };
        let expected = EndReason::AdapterNotStarted(Some("no lldb-dap".into()));
        for notice in [
            EditorNotice::Ended,
            EditorNotice::StartFailed {
                message: "did not start".into(),
            },
        ] {
            let mut driver = Driver::new();
            driver.attach();
            assert!(driver.send(Input::Notice(notice)).is_empty());
            assert_eq!(reason(&driver.finish(not_started())), Some(&expected));
        }

        // Without a better one, the editor's own reason is passed on.
        let failed = || {
            Input::Notice(EditorNotice::StartFailed {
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
        driver.send(Input::Notice(EditorNotice::Disconnecting));
        let expected = EndReason::LaunchFailed("no answer in time".into());
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&expected));

        // Also when the failure is read together with the end of the adapter, or after the
        // editor gave up on an adapter that does not end.
        let mut driver = Driver::new();
        driver.attach();
        let request = driver.run(1);
        driver.send(Input::Notice(EditorNotice::Ended));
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
        driver.send(Input::Notice(EditorNotice::RestartRequested {
            restarts: 1,
        }));
        driver.send(Input::Notice(EditorNotice::Disconnecting));
        assert_eq!(
            reason(&driver.finish(IN_ORDER)),
            Some(&EndReason::RestartNotConfirmed)
        );
    }

    #[test]
    fn a_program_that_the_adapter_lost_is_a_failure_unless_it_was_being_ended() {
        let lost = || Input::ProgramLost { restarts: 0 };
        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(lost());
        driver.send(Input::Notice(EditorNotice::Disconnecting));
        // The adapter itself ends in order.
        assert!(matches!(
            reason(&driver.finish(IN_ORDER)),
            Some(EndReason::AdapterFailed(message)) if message.contains("lost")
        ));

        let mut driver = Driver::new();
        driver.attach();
        driver.run(1);
        driver.send(Input::Notice(EditorNotice::Disconnecting));
        assert!(driver.send(lost()).is_empty());
        assert_eq!(reason(&driver.finish(IN_ORDER)), Some(&EndReason::Finished));
    }

    #[test]
    fn an_exit_code_is_shown_only_for_a_program_that_ended_by_itself() {
        let exited = || {
            Input::Notice(EditorNotice::Exited {
                restarts: 0,
                exit_code: 9,
            })
        };
        let generation = ExecutionGeneration::FIRST;
        let shown = |event| [Action::Notify(event)];

        let mut driver = Driver::new();
        driver.attach();
        let request = driver.request(1);
        driver.send(Input::GenerationRequested(request.clone()));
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
                1 => Input::Notice(EditorNotice::Disconnecting),
                _ => Input::Unguarded {
                    generation,
                    nonce: request.nonce,
                },
            });
            assert_eq!(driver.send(exited()), shown(Event::Stopped { generation }));
        }
    }
}
