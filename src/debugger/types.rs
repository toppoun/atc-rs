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

/// One output stream of the debugged program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

/// Why a session ended. Whether its processes are gone is another question: see [`Reclaim`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EndReason {
    /// The program ran, and the debug session ended in the editor: the program finished, or
    /// the user stopped it there.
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
    /// Not confirmed: processes may still run. No new session starts until that is settled.
    Unconfirmed {
        /// Where a later session finds this one. `None` if it cannot, because the files are
        /// gone and not even that could be written down.
        directory: Option<PathBuf>,
        detail: String,
    },
}

/// How a session ended. Sent once, as the last event. Neither part follows from the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Completion {
    pub(crate) reason: EndReason,
    pub(crate) reclaim: Reclaim,
}

/// What happened in a session. The state of the debugged program itself (running, stopped)
/// belongs to the adapter and the editor and is not reported here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// The request is waiting for an editor window.
    Published,
    Claimed,
    /// The program of this generation starts; both output streams are connected.
    Started {
        generation: ExecutionGeneration,
        pid: i32,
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
    /// The program ended while the session was being ended, so that its exit code is not its
    /// own. For display only.
    Stopped {
        generation: ExecutionGeneration,
    },
    /// The editor was asked to stop.
    Stopping,
    /// The adapter is being ended without the editor.
    Forcing,
    Completed(Completion),
}

/// Why a debug session could not be prepared. Nothing was started.
#[derive(Debug)]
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
    },
    Cancelled,
    Io(io::Error),
}

impl fmt::Display for DebuggerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(message)
            | Self::Target(message)
            | Self::Environment(message)
            | Self::Busy(message) => formatter.write_str(message),
            Self::Editor(error) => error.fmt(formatter),
            Self::Build { message, output } if output.trim().is_empty() => {
                formatter.write_str(message)
            }
            Self::Build { message, output } => {
                write!(formatter, "{message}\n{}", output.trim_end())
            }
            Self::Cancelled => formatter.write_str("cancelled before the debugger started"),
            Self::Io(error) => write!(formatter, "filesystem operation failed: {error}"),
        }
    }
}

impl std::error::Error for DebuggerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for DebuggerError {
    fn from(error: io::Error) -> Self {
        if crate::attempt::io_error_is_clean_cancellation(&error) {
            Self::Cancelled
        } else {
            Self::Io(error)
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

    #[test]
    fn editor_instances_are_single_safe_file_names() {
        assert!("12-ab".parse::<EditorInstanceId>().is_ok());
        for invalid in ["", "..", "a/b", "A", "a b", &"a".repeat(65)] {
            assert!(invalid.parse::<EditorInstanceId>().is_err(), "{invalid:?}");
        }
    }
}
