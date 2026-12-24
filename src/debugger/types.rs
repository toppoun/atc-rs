//! Identifiers and values shared by the debugger modules.
//!
//! Nothing here names a compiler, a debug adapter, or an operating system mechanism.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::io;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use crate::config::RunnerConfig;
use crate::model::Problem;
use crate::source_name::SourceName;

/// 128 random bits as 32 lowercase hexadecimal digits. Safe as a file name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct Token(String);

impl Token {
    const LEN: usize = 32;

    pub(crate) fn random() -> io::Result<Self> {
        let mut bytes = [0_u8; Self::LEN / 2];
        aws_lc_rs::rand::fill(&mut bytes)
            .map_err(|_| io::Error::other("the system random number generator failed"))?;
        Ok(Self(
            bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
        ))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Token {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let valid = value.len() == Self::LEN
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        valid
            .then_some(Self(value))
            .ok_or_else(|| "expected 32 lowercase hexadecimal digits".to_owned())
    }
}

impl std::str::FromStr for Token {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl From<Token> for String {
    fn from(token: Token) -> Self {
        token.0
    }
}

impl fmt::Display for Token {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One debug session: one source, one input, one build.
pub(crate) type SessionId = Token;

/// Ties an answer to the one request it answers, so that a file left by an earlier
/// request with the same number is never taken for the answer.
pub(crate) type Nonce = Token;

/// One running instance of an editor extension. Chosen by the extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct EditorInstanceId(String);

impl TryFrom<String> for EditorInstanceId {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let valid = (1..=64).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        valid
            .then_some(Self(value))
            .ok_or_else(|| "invalid editor instance ID".to_owned())
    }
}

impl std::str::FromStr for EditorInstanceId {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::try_from(value.to_owned())
    }
}

impl From<EditorInstanceId> for String {
    fn from(instance: EditorInstanceId) -> Self {
        instance.0
    }
}

/// One start of a debug adapter process within a session, counted from 1.
///
/// Not the same number as [`ExecutionGeneration`]: an adapter that handles Restart itself
/// runs several generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct AdapterInstanceId(pub(crate) u32);

/// How many adapters the editor has asked for in this session so far, as the extension counts
/// them. What the editor reports carries this number, because it knows no other one.
///
/// Not an [`AdapterInstanceId`]: which of them belongs to it is what the adapter's host
/// recorded. An adapter whose host never started has only this number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct EditorStart(pub(crate) u32);

/// One start of the debugged program within a session, counted from 1. Confirmed only by
/// the owner of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ExecutionGeneration(pub(crate) u32);

/// The number `n` of `gen/<n>.request.json`, counted from 1. Whoever asks for a run creates the
/// file with the first unused one.
///
/// Not an [`ExecutionGeneration`]: a run has the number of its request, but a request that is
/// refused uses its number up without a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RequestNumber(pub(crate) u32);

impl fmt::Display for RequestNumber {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

#[cfg(test)]
impl ExecutionGeneration {
    pub(crate) const FIRST: Self = Self(1);
}

impl fmt::Display for AdapterInstanceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl fmt::Display for ExecutionGeneration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// What to debug. The source (and with it the language) is fixed when the request is made
/// and checked again right before it is used; nothing falls back to another source.
#[derive(Debug, Clone)]
pub(crate) struct DebugTarget {
    pub(crate) contest_directory: PathBuf,
    pub(crate) contest_id: String,
    /// Every problem label of the Contest, which the source name was read under.
    pub(crate) labels: Vec<String>,
    pub(crate) problem: Problem,
    pub(crate) source: SourceName,
}

/// A request to debug `target` with the input of one sample.
#[derive(Debug, Clone)]
pub(crate) struct StartRequest {
    pub(crate) target: DebugTarget,
    /// The number of the sample as `atc test` counts it (`sample-<number>.in`).
    pub(crate) sample: NonZeroUsize,
    pub(crate) runner: RunnerConfig,
}

/// What a session debugs, as it was fixed when the session was prepared: nothing that is saved or
/// fetched later changes it. See [`SessionHandle::case`](super::SessionHandle::case).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DebugCase {
    /// What every run of the session reads.
    pub(crate) input: String,
    /// The expected output of the sample, read together with the input.
    pub(crate) expected: String,
    pub(crate) source: PathBuf,
    /// Of the source that the program was built from.
    pub(crate) source_sha256: String,
}

/// Samples can be long and are nobody's business in a message: only how long they are is shown.
impl fmt::Debug for DebugCase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DebugCase")
            .field("input", &format_args!("{} bytes", self.input.len()))
            .field("expected", &format_args!("{} bytes", self.expected.len()))
            .field("source", &self.source)
            .field("source_sha256", &self.source_sha256)
            .finish()
    }
}

/// What a source is now. Only its content counts, and only that of this one file: changed headers
/// are not noticed. Compare it with [`DebugCase::source_sha256`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceContent {
    Sha256(String),
    Missing,
    /// It cannot be told, with the reason.
    Unreadable(String),
}

/// One output stream of the debugged program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

/// Why a session ended. Whether its processes are gone is another question: see [`Reclaim`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EndReason {
    /// The debug session ended in the editor: the program ran and finished, or the user stopped
    /// it there. That includes a Stop while a run was on its way, before it was allowed to run
    /// (I-3 of DBG2_1_REVIEW_R1.md); a run that failed before that Stop is a failure.
    Finished,
    /// The program ran until the editor itself ended.
    EditorGone,
    /// The caller ended the session.
    Requested,
    /// No editor window took the request in time.
    NotClaimed,
    /// An editor window for this Contest answered that it cannot run the session.
    Rejected(String),
    /// The editor took the request but the debug adapter did not run, with the reason that the
    /// editor or the adapter host gave.
    AdapterNotStarted(Option<String>),
    /// The debug adapter ended in a way that nobody asked for, with the details.
    AdapterFailed(String),
    /// The program could not be started, with the reason.
    LaunchFailed(String),
    /// The editor restarted the program but the new run was not confirmed in time.
    RestartNotConfirmed,
    /// The process that watches the debug adapter disappeared.
    HostLost,
    /// The owner could not continue, with the reason.
    Failed(String),
    /// The session was not prepared, so its request was never published: nothing of it was
    /// started. A cancellation is one of these.
    NotPrepared(DebuggerError),
}

impl EndReason {
    pub(crate) fn is_failure(&self) -> bool {
        !matches!(self, Self::Finished | Self::EditorGone | Self::Requested)
    }
}

impl fmt::Display for EndReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Finished => formatter.write_str("the debug session ended in the editor"),
            Self::EditorGone => {
                formatter.write_str("the editor was closed while the program was debugged")
            }
            Self::Requested => formatter.write_str("the debug session was ended from atc"),
            Self::NotClaimed => formatter.write_str(
                "the editor did not answer the debug request (the extension may be busy or stopped)",
            ),
            Self::Rejected(message) => {
                write!(formatter, "the editor refused the session: {message}")
            }
            Self::AdapterNotStarted(None) => {
                formatter.write_str("the editor did not start the debug adapter")
            }
            Self::AdapterNotStarted(Some(message)) => {
                write!(formatter, "the debug adapter was not started: {message}")
            }
            Self::AdapterFailed(message) => {
                write!(formatter, "the debug adapter failed: {message}")
            }
            Self::LaunchFailed(message) => {
                write!(formatter, "the program could not be started: {message}")
            }
            Self::RestartNotConfirmed => {
                formatter.write_str("the restart of the program was not confirmed")
            }
            Self::HostLost => formatter.write_str("the debug adapter host disappeared"),
            Self::Failed(message) => formatter.write_str(message),
            Self::NotPrepared(error) => error.fmt(formatter),
        }
    }
}

/// What is left of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reclaim {
    /// Every process is confirmed to be gone, and the files were removed.
    Reclaimed,
    /// Nothing runs any more, but something is left that does no harm.
    ReclaimedWithWarning {
        /// Processes that ended but stay in the process table.
        zombies: usize,
        /// Why the files could not be removed. A later session removes them.
        files: Option<String>,
    },
    /// The session was not prepared, so its request was never published: no editor, adapter,
    /// or program of it was ever started. Whether the descendants of a cancelled compiler are
    /// gone is not looked at (R3-4 of DBG1_REVIEW_R3.md).
    NotStarted {
        /// Why the files of the session could not be removed. A later session removes them.
        /// `None` when nothing is left of them.
        files: Option<String>,
    },
    /// Not confirmed: processes may still run. No new session starts until that is settled.
    Unconfirmed {
        /// Where a later session finds this one. `None` if it cannot, because the files are
        /// gone and not even that could be written down.
        directory: Option<PathBuf>,
        detail: String,
    },
}

/// What the end of a session was, for a front end that treats a Stop, the end of the program, and
/// a failure differently. Only evidence counts: what can also have been something else is
/// [`EndKind::Unidentified`], and [`EndReason`] says what is known about it.
///
/// It tells nothing about what is left: that is [`Reclaim`] alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndKind {
    /// The program ended by itself with exit code 0, before the editor or atc ended anything.
    Finished,
    /// The same with another exit code.
    RuntimeError {
        exit_code: i64,
    },
    /// The user stopped it in the editor.
    StoppedInEditor,
    /// Something is known to have kept the program from being started.
    StartFailed,
    /// The caller ended the session, or cancelled its preparation.
    EndedByCaller,
    Unidentified,
}

/// How a session ended. Sent once, as the last event. What is left does not follow from how it
/// ended, nor the other way round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Completion {
    pub(crate) reason: EndReason,
    /// Decided together with `reason`, which does not tell all of it.
    pub(crate) kind: EndKind,
    pub(crate) reclaim: Reclaim,
}

impl Completion {
    /// The end of a session that was not prepared.
    pub(super) fn not_prepared(error: DebuggerError, reclaim: Reclaim) -> Self {
        let kind = match error {
            DebuggerError::Cancelled => EndKind::EndedByCaller,
            _ => EndKind::StartFailed,
        };
        Self {
            reason: EndReason::NotPrepared(error),
            kind,
            reclaim,
        }
    }
}

/// What happened in a session, in order. The state of the debugged program itself (running,
/// stopped) belongs to the adapter and the editor and is not reported here.
///
/// The first one is [`Event::Preparing`] with [`PrepareStep::Checking`], and the last one is
/// [`Event::Completed`], exactly once. The contracts on the order are in DBG2_DESIGN.md 5.5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// The session is being prepared. Only before [`Event::Published`].
    Preparing(PrepareStep),
    /// A note for the user, such as a warning about the environment or the build. Only before
    /// [`Event::Published`].
    Note(String),
    /// The request is waiting for an editor window.
    Published,
    Claimed,
    /// The permission to start the program of this generation was published: the debugger
    /// creates it now. That can take long; macOS may ask for a password meanwhile.
    Launching {
        generation: ExecutionGeneration,
    },
    /// The program of this generation was allowed to run (the permission `go` was published),
    /// once both output streams were connected. Not that it runs: it may wait at a breakpoint,
    /// and the hook may still give up before it reads the permission.
    Started {
        generation: ExecutionGeneration,
        pid: i32,
    },
    /// The output of this generation may have changed since the last time it was read. A hint
    /// only: it says neither how much nor what, and several changes come as one. Read it with
    /// [`SessionHandle::output`](super::SessionHandle::output) after this arrives.
    Output {
        generation: ExecutionGeneration,
    },
    /// This generation's output is complete and later output or notices of it are ignored.
    /// Its processes are confirmed gone only by [`Reclaim`].
    Expired {
        generation: ExecutionGeneration,
    },
    /// The program ended by itself, as the editor reported it. For display only.
    Exited {
        generation: ExecutionGeneration,
        exit_code: i64,
    },
    /// The editor reported the end of the program, but atc cannot tell how it ended: the exit code
    /// that was reported may not be its own, and the system told no other one. For display only.
    ExitUnknown {
        generation: ExecutionGeneration,
    },
    /// The program ended while the session was being ended, so that its exit code is not its
    /// own. For display only.
    Stopped {
        generation: ExecutionGeneration,
    },
    /// The user certainly stopped it in the editor, and nothing had ended or failed before. What is
    /// left of it is still there, and how the session ends is told by [`Event::Completed`] as ever:
    /// this only comes much earlier. At most once for each adapter that the editor starts, never
    /// after atc asked for the end. If the user restarts it after all, a [`Event::Launching`]
    /// follows. For display only.
    StoppedInEditor,
    /// The editor was asked to stop.
    Stopping,
    /// The adapter is being ended without the editor.
    Forcing,
    /// The end is decided, for this reason, which [`Event::Completed`] repeats. What is left is
    /// being looked at now.
    Reclaiming {
        reason: EndReason,
        /// A program of the session was still being created when it ended, so this first waits
        /// until the debugger is done with that (macOS, R3-1 of DBG1_REVIEW_R3.md): that can take
        /// much longer than the usual checks. Whether macOS shows a dialog then is not known.
        awaits_launch: bool,
    },
    Completed(Completion),
}

/// What the preparation of a session does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrepareStep {
    /// The adapter, the tools, the editor, and the state directory are checked.
    Checking,
    /// An earlier session is still being ended, and this one waits for that, but not long.
    WaitingForEarlier,
    /// The input is written and the program is built.
    Building,
}

/// Where a session is, as its events tell it. Nothing else changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Preparing(PrepareStep),
    /// The request was published, and no editor window took it yet.
    WaitingForEditor,
    /// An editor window took the request and starts the debug adapter.
    StartingDebugger,
    /// The permission to start this generation was published, and the program is being created.
    Launching(ExecutionGeneration),
    /// This generation was allowed to run ([`Event::Started`]). It may be stopped in the debugger.
    Running(ExecutionGeneration),
    /// The last run expired, and no next one was permitted yet: a Restart is under way, or the
    /// session is about to end.
    BetweenRuns,
    /// The end was asked for, through the editor, or without it if `forced`.
    Ending {
        forced: bool,
    },
    /// The end is decided, and what is left is looked at. See [`Event::Reclaiming`].
    Reclaiming {
        awaits_launch: bool,
    },
    Completed,
}

/// The last run that was allowed to run, as the events tell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunStatus {
    pub(crate) generation: ExecutionGeneration,
    pub(crate) pid: i32,
    /// Its output is complete, and nothing more is told about it ([`Event::Expired`]). Not that
    /// its processes are gone: only [`Completion::reclaim`] tells that.
    pub(crate) expired: bool,
    pub(crate) end: Option<RunEnd>,
}

/// How a run ended, as the editor reported it. For display only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunEnd {
    Exited(i64),
    /// See [`Event::ExitUnknown`].
    Unknown,
    /// It ended while the session was being ended.
    Stopped,
}

/// The state of a session: the fold of the events that were added to its queue, in their order.
/// Output is not part of it: [`Event::Output`] does not change it, and how much output there is
/// comes from the output itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionSnapshot {
    /// How many events other than [`Event::Output`] are in this state. The `k`-th such event that
    /// a front end takes is the one that made it `k`.
    pub(crate) revision: u64,
    pub(crate) phase: Phase,
    /// The last run that was allowed to run.
    pub(crate) run: Option<RunStatus>,
    /// Only once the session is over.
    pub(crate) completion: Option<Completion>,
}

impl Default for SessionSnapshot {
    fn default() -> Self {
        Self {
            revision: 0,
            phase: Phase::Preparing(PrepareStep::Checking),
            run: None,
            completion: None,
        }
    }
}

impl SessionSnapshot {
    /// Takes `event` in. Nothing here can panic, so a lock around it is never left in between.
    ///
    /// Once the end was asked for, the phase never goes back to an earlier one: later events of a
    /// run still update [`Self::run`].
    pub(crate) fn apply(&mut self, event: &Event) {
        if matches!(event, Event::Output { .. }) {
            return;
        }
        self.revision = self.revision.saturating_add(1);
        let generation = event_generation(event);
        let run = self
            .run
            .as_mut()
            .filter(|run| Some(run.generation) == generation);
        let phase = match event {
            Event::Preparing(step) => Phase::Preparing(*step),
            Event::Note(_) | Event::Output { .. } | Event::StoppedInEditor => return,
            Event::Published => Phase::WaitingForEditor,
            Event::Claimed => Phase::StartingDebugger,
            Event::Launching { generation } => Phase::Launching(*generation),
            Event::Started { generation, pid } => {
                self.run = Some(RunStatus {
                    generation: *generation,
                    pid: *pid,
                    expired: false,
                    end: None,
                });
                Phase::Running(*generation)
            }
            Event::Exited { exit_code, .. } => {
                if let Some(run) = run {
                    run.end = Some(RunEnd::Exited(*exit_code));
                }
                return;
            }
            Event::ExitUnknown { .. } => {
                if let Some(run) = run {
                    run.end = Some(RunEnd::Unknown);
                }
                return;
            }
            Event::Stopped { .. } => {
                if let Some(run) = run {
                    run.end = Some(RunEnd::Stopped);
                }
                return;
            }
            Event::Expired { generation } => {
                if let Some(run) = run {
                    run.expired = true;
                }
                match self.phase {
                    Phase::Launching(current) | Phase::Running(current)
                        if current == *generation =>
                    {
                        Phase::BetweenRuns
                    }
                    _ => return,
                }
            }
            Event::Stopping => Phase::Ending { forced: false },
            Event::Forcing => Phase::Ending { forced: true },
            Event::Reclaiming { awaits_launch, .. } => Phase::Reclaiming {
                awaits_launch: *awaits_launch,
            },
            Event::Completed(completion) => {
                self.completion = Some(completion.clone());
                Phase::Completed
            }
        };
        if phase.stage() >= self.phase.stage() {
            self.phase = phase;
        }
    }
}

impl Phase {
    /// How far towards the end: a phase is never followed by one with a lower stage.
    fn stage(self) -> u8 {
        match self {
            Self::Preparing(_)
            | Self::WaitingForEditor
            | Self::StartingDebugger
            | Self::Launching(_)
            | Self::Running(_)
            | Self::BetweenRuns => 0,
            Self::Ending { forced: false } => 1,
            Self::Ending { forced: true } => 2,
            Self::Reclaiming { .. } => 3,
            Self::Completed => 4,
        }
    }
}

/// The generation that an event is about.
fn event_generation(event: &Event) -> Option<ExecutionGeneration> {
    match event {
        Event::Launching { generation }
        | Event::Started { generation, .. }
        | Event::Output { generation }
        | Event::Expired { generation }
        | Event::Exited { generation, .. }
        | Event::ExitUnknown { generation }
        | Event::Stopped { generation } => Some(*generation),
        _ => None,
    }
}

/// Why a debug session could not be prepared. Nothing was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DebuggerError {
    /// The platform or the language has no debugger support.
    Unsupported(String),
    /// The requested source or sample cannot be used.
    Target(String),
    /// A tool that this adapter needs is missing.
    Environment(String),
    /// An earlier session, or another process that uses the debugger, is in the way.
    Busy(String),
    /// The editor integration cannot take the session.
    Editor(super::editor::EditorUnavailable),
    /// The program could not be built, with the compiler's output.
    Build {
        message: String,
        output: String,
        /// Of the source right before the compiler got it.
        source_sha256: Box<str>,
    },
    Cancelled,
    /// A file or directory could not be used. Only what tells the error is kept, so that the
    /// error can be compared and passed on in an event.
    Io {
        kind: io::ErrorKind,
        message: String,
    },
}

/// The message of a [`DebuggerError::Build`] whose output is what the compiler has against the
/// source.
pub(crate) const NOT_COMPILED: &str = "the source could not be compiled";

impl fmt::Display for DebuggerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message)
            | Self::Target(message)
            | Self::Environment(message)
            | Self::Busy(message) => formatter.write_str(message),
            Self::Editor(error) => error.fmt(formatter),
            Self::Build {
                message, output, ..
            } if output.trim().is_empty() => formatter.write_str(message),
            Self::Build {
                message, output, ..
            } => {
                write!(formatter, "{message}\n{}", output.trim_end())
            }
            Self::Cancelled => formatter.write_str("cancelled before the debugger started"),
            Self::Io { message, .. } => write!(formatter, "filesystem operation failed: {message}"),
        }
    }
}

impl std::error::Error for DebuggerError {}

impl From<io::Error> for DebuggerError {
    fn from(error: io::Error) -> Self {
        if crate::attempt::io_error_is_clean_cancellation(&error) {
            Self::Cancelled
        } else {
            Self::Io {
                kind: error.kind(),
                message: error.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_only_the_exact_form_is_read_back() {
        let token = Token::random().unwrap();
        assert_ne!(token, Token::random().unwrap());
        assert_eq!(token.as_str().parse::<Token>().unwrap(), token);
        for invalid in [
            "",
            "../../../../../../etc/passwd....",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef/123456789abcdef",
        ] {
            assert!(invalid.parse::<Token>().is_err(), "{invalid:?}");
            assert!(serde_json::from_value::<Token>(invalid.into()).is_err());
        }
    }

    fn folded(events: &[Event]) -> SessionSnapshot {
        let mut snapshot = SessionSnapshot::default();
        events.iter().for_each(|event| snapshot.apply(event));
        snapshot
    }

    const ONE: ExecutionGeneration = ExecutionGeneration(1);
    const TWO: ExecutionGeneration = ExecutionGeneration(2);

    fn completion() -> Completion {
        Completion {
            reason: EndReason::Finished,
            kind: EndKind::Finished,
            reclaim: Reclaim::Reclaimed,
        }
    }

    /// Every kind goes with everything that can be left, and a front end gets both as they are.
    #[test]
    fn how_a_session_ended_and_what_is_left_are_separate() {
        let kinds = [
            EndKind::Finished,
            EndKind::RuntimeError { exit_code: 3 },
            EndKind::StoppedInEditor,
            EndKind::StartFailed,
            EndKind::EndedByCaller,
            EndKind::Unidentified,
        ];
        let left = [
            Reclaim::Reclaimed,
            Reclaim::ReclaimedWithWarning {
                zombies: 1,
                files: Some("busy".into()),
            },
            Reclaim::NotStarted { files: None },
            Reclaim::NotStarted {
                files: Some("busy".into()),
            },
            Reclaim::Unconfirmed {
                directory: None,
                detail: "unknown".into(),
            },
        ];
        for kind in kinds {
            for reclaim in &left {
                let ended = Completion {
                    reason: EndReason::Finished,
                    kind,
                    reclaim: reclaim.clone(),
                };
                let snapshot = folded(&[Event::Completed(ended.clone())]);
                let told = snapshot.completion.unwrap();
                assert_eq!((told.kind, &told.reclaim), (kind, reclaim));
                assert_eq!(told, ended);
            }
        }
        // A preparation that failed says nothing about what is left beyond what it was told.
        for reclaim in left {
            for (error, kind) in [
                (DebuggerError::Cancelled, EndKind::EndedByCaller),
                (DebuggerError::Busy("busy".into()), EndKind::StartFailed),
            ] {
                let ended = Completion::not_prepared(error.clone(), reclaim.clone());
                assert_eq!(ended.reason, EndReason::NotPrepared(error));
                assert_eq!((ended.kind, &ended.reclaim), (kind, &reclaim));
            }
        }
    }

    /// Every row of DBG2_DESIGN.md 5.6, in the order of a session with a Restart.
    #[test]
    fn the_state_follows_each_event() {
        let started = |generation, pid| Event::Started { generation, pid };
        let steps = [
            (
                Event::Preparing(PrepareStep::Checking),
                Phase::Preparing(PrepareStep::Checking),
            ),
            (
                Event::Note("warning".into()),
                Phase::Preparing(PrepareStep::Checking),
            ),
            (
                Event::Preparing(PrepareStep::WaitingForEarlier),
                Phase::Preparing(PrepareStep::WaitingForEarlier),
            ),
            (
                Event::Preparing(PrepareStep::Building),
                Phase::Preparing(PrepareStep::Building),
            ),
            (Event::Published, Phase::WaitingForEditor),
            (Event::Claimed, Phase::StartingDebugger),
            (Event::Launching { generation: ONE }, Phase::Launching(ONE)),
            (started(ONE, 7), Phase::Running(ONE)),
            (Event::Output { generation: ONE }, Phase::Running(ONE)),
            (Event::Expired { generation: ONE }, Phase::BetweenRuns),
            (Event::Launching { generation: TWO }, Phase::Launching(TWO)),
            (started(TWO, 8), Phase::Running(TWO)),
            (
                Event::Exited {
                    generation: TWO,
                    exit_code: 3,
                },
                Phase::Running(TWO),
            ),
            (Event::StoppedInEditor, Phase::Running(TWO)),
            (Event::Stopping, Phase::Ending { forced: false }),
            (Event::Forcing, Phase::Ending { forced: true }),
            (
                Event::Expired { generation: TWO },
                Phase::Ending { forced: true },
            ),
            (
                Event::Reclaiming {
                    reason: EndReason::Finished,
                    awaits_launch: true,
                },
                Phase::Reclaiming {
                    awaits_launch: true,
                },
            ),
            (Event::Completed(completion()), Phase::Completed),
        ];
        let mut snapshot = SessionSnapshot::default();
        let mut revision = 0;
        for (event, phase) in steps {
            snapshot.apply(&event);
            revision += u64::from(!matches!(event, Event::Output { .. }));
            assert_eq!(
                (snapshot.phase, snapshot.revision),
                (phase, revision),
                "{event:?}"
            );
        }
        assert_eq!(
            snapshot.run,
            Some(RunStatus {
                generation: TWO,
                pid: 8,
                expired: true,
                end: Some(RunEnd::Exited(3)),
            })
        );
        assert_eq!(snapshot.completion, Some(completion()));
    }

    /// What is decided to end never goes back, but the run still takes what is said about it.
    #[test]
    fn an_end_never_goes_back_to_an_earlier_phase() {
        let running = [
            Event::Published,
            Event::Claimed,
            Event::Launching { generation: ONE },
            Event::Started {
                generation: ONE,
                pid: 7,
            },
        ];
        let later = [
            Event::Launching { generation: TWO },
            Event::Started {
                generation: TWO,
                pid: 8,
            },
            Event::Expired { generation: TWO },
            Event::Published,
            Event::Preparing(PrepareStep::Building),
        ];
        let ends = [
            (vec![Event::Stopping], Phase::Ending { forced: false }),
            (
                vec![Event::Stopping, Event::Forcing],
                Phase::Ending { forced: true },
            ),
            (
                vec![Event::Reclaiming {
                    reason: EndReason::Requested,
                    awaits_launch: false,
                }],
                Phase::Reclaiming {
                    awaits_launch: false,
                },
            ),
            (vec![Event::Completed(completion())], Phase::Completed),
        ];
        for (end, phase) in ends {
            let mut snapshot = folded(&running);
            end.iter().for_each(|event| snapshot.apply(event));
            for event in &later {
                snapshot.apply(event);
                assert_eq!(snapshot.phase, phase, "{event:?} after {end:?}");
            }
            // Less of an end, too.
            for event in [Event::Stopping, Event::Forcing] {
                let before = snapshot.phase;
                snapshot.apply(&event);
                assert!(
                    snapshot.phase.stage() >= before.stage(),
                    "{event:?} after {end:?}"
                );
            }
            assert_eq!(
                snapshot.run.unwrap().generation,
                TWO,
                "the run is still told"
            );
        }
        // The end of a run that is not the last one that started changes nothing.
        let mut snapshot = folded(&running);
        snapshot.apply(&Event::Stopped { generation: TWO });
        snapshot.apply(&Event::Expired { generation: TWO });
        assert_eq!(snapshot.phase, Phase::Running(ONE));
        assert_eq!(snapshot.run.unwrap().end, None);
        assert!(!snapshot.run.unwrap().expired);
        // A run that never started: its expiry ends its launch.
        let mut snapshot = folded(&running[..3]);
        snapshot.apply(&Event::Expired { generation: ONE });
        assert_eq!((snapshot.phase, snapshot.run), (Phase::BetweenRuns, None));
    }

    #[test]
    fn a_run_keeps_how_it_ended_and_no_exit_code_that_is_not_known() {
        let running = [
            Event::Launching { generation: ONE },
            Event::Started {
                generation: ONE,
                pid: 7,
            },
        ];
        type Told = fn(ExecutionGeneration) -> Event;
        let ends: [(Told, RunEnd); 3] = [
            (
                |generation| Event::Exited {
                    generation,
                    exit_code: 0,
                },
                RunEnd::Exited(0),
            ),
            (
                |generation| Event::ExitUnknown { generation },
                RunEnd::Unknown,
            ),
            (|generation| Event::Stopped { generation }, RunEnd::Stopped),
        ];
        for (told, end) in ends {
            let mut snapshot = folded(&running);
            snapshot.apply(&told(TWO));
            assert_eq!(snapshot.run.unwrap().end, None, "of another run: {end:?}");
            snapshot.apply(&told(ONE));
            assert_eq!(snapshot.run.unwrap().end, Some(end));
            assert_eq!(snapshot.phase, Phase::Running(ONE));
        }
    }

    #[test]
    fn a_case_shows_no_text_of_the_sample() {
        let case = DebugCase {
            input: "secret input".into(),
            expected: "secret".into(),
            source: "A.cpp".into(),
            source_sha256: "abc".into(),
        };
        let shown = format!("{case:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("12 bytes") && shown.contains("6 bytes"));
    }

    #[test]
    fn errors_keep_what_they_say_and_compare() {
        let error = DebuggerError::from(io::Error::new(io::ErrorKind::NotFound, "gone"));
        assert_eq!(
            error,
            DebuggerError::Io {
                kind: io::ErrorKind::NotFound,
                message: "gone".into()
            }
        );
        assert_eq!(error.to_string(), "filesystem operation failed: gone");
        let reason = EndReason::NotPrepared(error.clone());
        assert!(reason.is_failure());
        assert_eq!(reason.to_string(), error.to_string());
        assert_eq!(
            EndReason::NotPrepared(DebuggerError::Cancelled).to_string(),
            "cancelled before the debugger started"
        );
    }

    #[test]
    fn editor_instances_are_single_safe_file_names() {
        assert!("12-ab".parse::<EditorInstanceId>().is_ok());
        for invalid in ["", "..", "a/b", "A", "a b", &"a".repeat(65)] {
            assert!(invalid.parse::<EditorInstanceId>().is_err(), "{invalid:?}");
        }
    }
}
