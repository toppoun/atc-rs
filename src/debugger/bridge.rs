//! The files that the owner, an editor extension, the adapter host, and the launch hook
//! exchange. These are formats on disk, not the state of a session.
//!
//! No file names an executable, a command, an argument, or an environment variable for
//! another process to run: an editor and its adapter host decide those themselves.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::PathBuf;

use super::store::{PrivateDir, SessionDir};
use super::types::{
    AdapterInstanceId, EditorInstanceId, EditorStart, ExecutionGeneration, Nonce, SessionId, Stream,
};

/// Version of every format in this module. A reader refuses any other version and does not
/// convert it: the debugger was not released with version 1.
pub(super) const PROTOCOL: u32 = 2;

/// Notices of the editor that may wait unread; the extension stops writing beyond it.
pub(super) const MAX_PENDING_STATUS: u32 = 64;

pub(super) const REQUEST: &str = "request.json";
pub(super) const CLAIM: &str = "claim.json";
pub(super) const SESSION: &str = "session.json";
pub(super) const STOP: &str = "stop.json";
pub(super) const LOST: &str = "lost.json";

/// `session.json`: written when the session directory is created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionRecord {
    pub(super) protocol: u32,
    pub(super) session: SessionId,
    /// Identifies the running operating system. Processes do not outlive it.
    pub(super) boot: String,
}

impl SessionRecord {
    /// The record of a session. A record of another protocol version is not interpreted.
    pub(super) fn read(root: &PrivateDir) -> Result<Self, String> {
        Self::read_from(root, SESSION)
    }

    /// The same from the file `name` in `directory`.
    pub(super) fn read_from(directory: &PrivateDir, name: &str) -> Result<Self, String> {
        let record = directory
            .read::<serde_json::Value>(name)
            .map_err(|error| error.to_string())?
            .ok_or("it has no record")?;
        if !is_this_protocol(&record) {
            return Err(format!(
                "another version of atc made it (protocol {}; this atc uses {PROTOCOL})",
                protocol_of(&record)
            ));
        }
        serde_json::from_value(record).map_err(|error| format!("its record is invalid: {error}"))
    }
}

/// `lost.json`: records of this session disappeared while it had an owner. What is left of the
/// files then cannot show that its processes ended, so later sessions must not conclude that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Lost {
    pub(super) detail: String,
}

/// Another version may have other fields, so this is looked at before anything else.
fn is_this_protocol(value: &serde_json::Value) -> bool {
    value.get("protocol").and_then(serde_json::Value::as_u64) == Some(PROTOCOL.into())
}

/// The version that a file names, for the user.
fn protocol_of(value: &serde_json::Value) -> String {
    value
        .get("protocol")
        .and_then(serde_json::Value::as_u64)
        .map_or_else(|| "unknown".into(), |version| version.to_string())
}

/// `request.json`: asks an editor window to debug the prepared session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request {
    pub(super) protocol: u32,
    pub(super) session: SessionId,
    /// Shown by the editor.
    pub(super) name: String,
    /// The names of the language and the adapter kind, never a path.
    pub(super) language: String,
    pub(super) adapter: String,
    pub(super) contest_directory: PathBuf,
    pub(super) source: PathBuf,
    /// SHA-256 of the source that the program was built from, in hexadecimal.
    pub(super) source_sha256: String,
}

/// `editors/<instance>.json`: a running extension and the folders its window shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EditorRegistration {
    pub(super) protocol: u32,
    pub(super) instance: EditorInstanceId,
    pub(super) version: String,
    pub(super) pid: i32,
    #[serde(default)]
    pub(super) workspace_folders: Vec<PathBuf>,
}

/// `claim.json`: created exclusively by the window that runs the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Claim {
    pub(super) session: SessionId,
    pub(super) instance: EditorInstanceId,
}

/// `replies/<instance>.json`: why a window that shows the Contest did not claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Reply {
    pub(super) message: String,
}

/// `status/<sequence>.json`: one notice of the window that claimed the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EditorNotice {
    /// The adapter that this is about. What the editor sends to or gets from an earlier
    /// adapter keeps the number of that one, however late it is written.
    pub(super) start: EditorStart,
    #[serde(flatten)]
    pub(super) event: EditorEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "event",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum EditorEvent {
    /// The editor could not start the debug session.
    StartFailed {
        #[serde(default)]
        message: String,
    },
    /// The user restarted the program. `restarts` counts the ones that this adapter handles
    /// itself, including this one.
    RestartRequested { restarts: u32 },
    /// The editor told the adapter to end, and not for a Restart.
    Disconnecting,
    /// The adapter reported an exit code after `restarts` restarts.
    Exited { restarts: u32, exit_code: i64 },
    /// The editor's debug session is over.
    Ended,
}

/// `adapters/<a>.started.json`: a host holds `<a>.lock` and is about to start an adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdapterStarted {
    pub(super) protocol: u32,
    pub(super) adapter: AdapterInstanceId,
    pub(super) nonce: Nonce,
    /// What the editor calls this adapter.
    pub(super) start: EditorStart,
}

/// A process told apart from later ones that reuse its number by its start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProcessId {
    pub(super) pid: i32,
    pub(super) start_seconds: u64,
    pub(super) start_microseconds: u64,
}

/// `adapters/<a>.process.json`: the adapter process itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdapterProcess {
    pub(super) process: ProcessId,
}

/// `adapters/<a>.result.json`: the last thing a host writes before it releases its lock.
/// How the adapter ended and what is left of it are separate facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdapterResult {
    pub(super) nonce: Nonce,
    pub(super) end: AdapterEnd,
    pub(super) left: Left,
}

/// How an adapter ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum AdapterEnd {
    /// It never ran.
    NotStarted { message: String },
    /// By itself, with this exit code.
    Exited { code: i32 },
    /// By a signal that its host did not send.
    Signalled { signal: i32 },
    /// Its host ended it.
    Stopped { cause: StopCause },
    /// Its host could not watch it and ended it.
    Unwatched { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum StopCause {
    /// The host was told to end. Editors do that when their debug session is over.
    Asked,
    EditorGone,
    OwnerGone,
}

/// What the host of an adapter knows to be left when it ends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Left {
    /// Nothing that the adapter started runs any more.
    pub(super) reclaimed: bool,
    /// Processes that have ended but stay in the process table.
    #[serde(default)]
    pub(super) zombies: Vec<ProcessId>,
    /// Processes that still ran. Other files may not name them.
    #[serde(default)]
    pub(super) running: Vec<ProcessId>,
    /// What no later look at the processes can settle.
    #[serde(default)]
    pub(super) unclear: Vec<String>,
}

/// `gen/<n>.request.json`: generation `n` is asked for by whoever starts the program: the
/// launch hook of an adapter that handles Restart itself, or else the host of a new adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GenerationRequest {
    pub(super) session: SessionId,
    pub(super) adapter: AdapterInstanceId,
    pub(super) adapter_nonce: Nonce,
    pub(super) generation: ExecutionGeneration,
    pub(super) nonce: Nonce,
}

/// What was found under the name of a request. Files appear complete, so neither changes later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RequestFile {
    Request(GenerationRequest),
    /// The content is no request, with the details.
    Malformed(String),
}

/// A file that the hook must find unchanged when it opens the path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileReference {
    pub(super) path: PathBuf,
    pub(super) device: u64,
    pub(super) inode: u64,
}

/// `gen/<n>.ready.json`: the owner's answer to the request with the same nonce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ready {
    pub(super) session: SessionId,
    pub(super) adapter: AdapterInstanceId,
    pub(super) generation: ExecutionGeneration,
    pub(super) nonce: Nonce,
    #[serde(flatten)]
    pub(super) answer: ReadyAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "answer",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum ReadyAnswer {
    Launch { grant: Grant },
    Refused { message: String },
}

impl ReadyAnswer {
    /// Whether a program may have been created after this answer, whatever it was given.
    pub(super) fn permits(&self) -> bool {
        match self {
            Self::Launch { .. } => true,
            Self::Refused { .. } => false,
        }
    }
}

/// What a permitted start is given. Which kind it is depends on the adapter, and a reader
/// refuses one that it does not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum Grant {
    /// The launch hook opens these files as the standard streams of the program.
    Files {
        stdin: FileReference,
        stdout: FileReference,
        stderr: FileReference,
        cwd: PathBuf,
    },
    /// The owner made the job of the adapter (Windows), under this name. The host opens the job by
    /// the name that it knows itself, and takes this only as the owner's word that it is there.
    Job { job: String },
}

/// `gen/<n>.launched.json`: the program is stopped before its first instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Launched {
    pub(super) nonce: Nonce,
    pub(super) process: ProcessId,
}

/// `gen/<n>.guard.json`: a guard joined the program's process group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GuardRecord {
    pub(super) nonce: Nonce,
    pub(super) debug_server: ProcessId,
}

/// `gen/<n>.unguarded.json`: one half of the guard disappeared while the program ran, so the
/// other half ended the program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Unguarded {
    pub(super) nonce: Nonce,
}

/// `gen/<n>.go.json`: whether the program may run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Go {
    pub(super) nonce: Nonce,
    pub(super) proceed: bool,
    pub(super) message: String,
}

/// `gen/<n>.failed.json`: the hook gave up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Failed {
    pub(super) nonce: Nonce,
    pub(super) message: String,
    /// Whether a process had been created.
    pub(super) launched: bool,
    /// That process, if it could be identified.
    #[serde(default)]
    pub(super) process: Option<ProcessId>,
    /// Its number, also when it ended before it could be identified.
    #[serde(default)]
    pub(super) pid: Option<i32>,
}

/// `<number>.<kind>.json` in `adapters/` and `gen/`.
pub(super) fn numbered(number: u32, kind: &str) -> String {
    format!("{number}.{kind}.json")
}

pub(super) fn adapter_lock(adapter: AdapterInstanceId) -> String {
    format!("{adapter}.lock")
}

/// The numbers `n` for which `<n>.<suffix>` is one of `names`, in order.
pub(super) fn numbers(names: &[String], suffix: &str) -> Vec<u32> {
    let mut numbers = names
        .iter()
        .filter_map(|name| name.strip_suffix(suffix)?.strip_suffix('.'))
        .filter_map(|number| {
            let parsed = number.parse::<u32>().ok()?;
            (parsed > 0 && parsed.to_string() == number).then_some(parsed)
        })
        .collect::<Vec<_>>();
    numbers.sort_unstable();
    numbers
}

pub(super) fn stream_name(generation: ExecutionGeneration, stream: Stream) -> String {
    match stream {
        Stream::Stdout => format!("{generation}.out"),
        Stream::Stderr => format!("{generation}.err"),
    }
}

/// Reads the editor's notices in order. Each is removed once read, so the directory does
/// not grow while the owner lives.
#[derive(Debug)]
pub(super) struct NoticeReader {
    next: u32,
}

impl NoticeReader {
    pub(super) fn new() -> Self {
        Self { next: 1 }
    }

    /// The notices that are there, in order, up to the first that is not there yet.
    ///
    /// Files appear complete, so one whose content is no notice of this version never becomes
    /// one: it is removed and passed over, as one that carries nothing the session depends on. The
    /// same holds for whatever has the name of a notice but is no regular file (a link, a
    /// directory, a reparse point): the extension writes nothing else, and no such entry turns
    /// into a file under the same name. It is looked at without following it, and removed
    /// without touching what it names (Q-3 of DBG1_WC4_REVIEW_R1.md).
    ///
    /// Every other error says nothing about the notice (it may be open in another program for a
    /// moment): it stays, its number stays the next one, and it is read again the next time, like
    /// a request for a generation (`requests::Requests::read`). Nothing after it is read before it,
    /// and nothing that was passed over counts as anything the editor said.
    pub(super) fn read(&mut self, directory: &SessionDir) -> io::Result<Vec<EditorNotice>> {
        let mut notices = Vec::new();
        for _ in 0..MAX_PENDING_STATUS {
            let name = format!("{}.json", self.next);
            let notice = match directory.status.read::<EditorNotice>(&name) {
                Ok(None) => break,
                Ok(Some(notice)) => Some(notice),
                Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
                // What it is decides, not the error, which differs between systems.
                Err(_) => match directory.status.is_regular_file(&name) {
                    Ok(Some(false)) => {
                        directory.status.remove_entry(&name)?;
                        self.next += 1;
                        continue;
                    }
                    // A file that cannot be read now, or something that cannot be looked at.
                    Ok(Some(true) | None) | Err(_) => break,
                },
            };
            directory.status.remove_file(&name)?;
            self.next += 1;
            notices.extend(notice);
        }
        Ok(notices)
    }
}

/// Why a process that was handed a session ID may not work on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Refusal(pub(super) String);

/// Reads and checks the request of a session for the editor's side. Whether the owner is
/// alive is checked separately: it needs a lock of the platform.
pub(super) fn checked_request(directory: &SessionDir) -> Result<Request, Refusal> {
    let refuse = |message: String| Err(Refusal(message));
    let request = match directory.root.read::<serde_json::Value>(REQUEST) {
        Ok(Some(request)) => request,
        Ok(None) => return refuse("the session has no request".into()),
        Err(error) => return refuse(format!("the request cannot be read: {error}")),
    };
    if !is_this_protocol(&request) {
        return refuse(format!(
            "the request uses another protocol version ({}; this atc supports {PROTOCOL})",
            protocol_of(&request)
        ));
    }
    let request = match serde_json::from_value::<Request>(request) {
        Ok(request) => request,
        Err(error) => return refuse(format!("the request is invalid: {error}")),
    };
    if directory.root.path().file_name() != Some(request.session.as_str().as_ref()) {
        return refuse("the request belongs to another session".into());
    }
    if !request.contest_directory.is_absolute()
        || request.source.parent() != Some(request.contest_directory.as_path())
    {
        return refuse("the source is not in the contest directory".into());
    }
    match directory.root.contains(STOP) {
        Ok(false) => Ok(request),
        Ok(true) => refuse("the session is ending".into()),
        Err(error) => refuse(format!("the session cannot be read: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::store::Store;
    use serde_json::json;
    use std::path::Path;

    fn session() -> (tempfile::TempDir, SessionId, SessionDir) {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_at(temp.path(), &["atc", "debugger"]).unwrap();
        let session = SessionId::random().unwrap();
        let directory = SessionDir::create(&store.sessions, &session).unwrap();
        (temp, session, directory)
    }

    fn request(session: &SessionId, contest: &Path) -> Request {
        Request {
            protocol: PROTOCOL,
            session: session.clone(),
            name: "A.cpp (Sample 1)".into(),
            language: "cpp".into(),
            adapter: "lldb-dap".into(),
            contest_directory: contest.to_path_buf(),
            source: contest.join("A.cpp"),
            source_sha256: "0".repeat(64),
        }
    }

    #[test]
    fn only_a_complete_request_of_this_session_and_version_is_accepted() {
        let (temp, id, directory) = session();
        let contest = temp.path().join("abc 日本語");
        let message = |directory: &SessionDir| checked_request(directory).unwrap_err().0;
        let put = |value: serde_json::Value| {
            directory.root.remove_file(REQUEST).unwrap();
            directory.root.publish(REQUEST, &value).unwrap();
        };
        assert!(message(&directory).contains("no request"));

        let valid = serde_json::to_value(request(&id, &contest)).unwrap();
        put(valid.clone());
        assert_eq!(checked_request(&directory).unwrap(), request(&id, &contest));

        let mut other = valid.clone();
        other["protocol"] = json!(PROTOCOL + 1);
        other["unknownField"] = json!(true);
        put(other);
        assert!(message(&directory).contains("protocol version"));

        let mut other = valid.clone();
        other["session"] = json!(SessionId::random().unwrap());
        put(other);
        assert!(message(&directory).contains("another session"));

        for source in [
            temp.path().join("A.cpp"),
            contest.join("sub").join("A.cpp"),
            "A.cpp".into(),
        ] {
            let mut other = valid.clone();
            other["source"] = json!(source);
            put(other);
            assert!(message(&directory).contains("contest directory"));
        }

        directory.root.remove_file(REQUEST).unwrap();
        directory
            .root
            .create_file(REQUEST, &serde_json::to_vec(&valid).unwrap()[..20])
            .unwrap();
        assert!(message(&directory).contains("cannot be read"));

        put(valid);
        directory.root.publish(STOP, &json!({})).unwrap();
        assert!(message(&directory).contains("ending"));
    }

    #[test]
    fn a_request_names_no_executable_or_command() {
        let (temp, id, _directory) = session();
        let value = serde_json::to_value(request(&id, temp.path())).unwrap();
        let mut fields = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "adapter",
                "contestDirectory",
                "language",
                "name",
                "protocol",
                "session",
                "source",
                "sourceSha256"
            ]
        );
    }

    #[test]
    fn notices_are_read_once_in_order_and_removed() {
        let (_temp, _id, directory) = session();
        let mut reader = NoticeReader::new();
        let put = |number: u32, value: serde_json::Value| {
            directory
                .status
                .publish(&format!("{number}.json"), &value)
                .unwrap();
        };
        // A later notice waits for the missing one.
        put(
            2,
            json!({"start": 1, "event": "exited", "restarts": 0, "exitCode": 7}),
        );
        assert!(reader.read(&directory).unwrap().is_empty());
        put(
            1,
            json!({"start": 1, "event": "restartRequested", "restarts": 1}),
        );
        put(3, json!({"start": 1, "event": "somethingNew", "field": 1}));
        put(4, json!({"start": 2, "event": "ended"}));
        // Nothing tells which adapter this one is about, as in version 1.
        put(5, json!({"event": "ended"}));
        let notice = |start, event| EditorNotice {
            start: EditorStart(start),
            event,
        };
        assert_eq!(
            reader.read(&directory).unwrap(),
            [
                notice(1, EditorEvent::RestartRequested { restarts: 1 }),
                notice(
                    1,
                    EditorEvent::Exited {
                        restarts: 0,
                        exit_code: 7
                    }
                ),
                notice(2, EditorEvent::Ended),
            ]
        );
        assert!(directory.status.names().unwrap().is_empty());
        // A number that was already read is not read again.
        put(1, json!({"start": 1, "event": "ended"}));
        assert!(reader.read(&directory).unwrap().is_empty());
    }

    /// A notice that cannot be read for a moment is neither removed nor passed over, and nothing
    /// after it is read before it. Only one that is complete but no notice is passed over.
    #[test]
    fn a_notice_that_cannot_be_read_for_a_moment_is_read_later() {
        let (_temp, _id, directory) = session();
        let mut reader = NoticeReader::new();
        let put = |number: u32, value: serde_json::Value| {
            directory
                .status
                .publish(&format!("{number}.json"), &value)
                .unwrap();
        };
        put(1, json!({"start": 1, "event": "disconnecting"}));
        put(2, json!({"start": 1, "event": "ended"}));
        let path = directory.status.file("1.json");
        {
            let _unreadable = unreadable(&path);
            for _ in 0..3 {
                assert!(reader.read(&directory).unwrap().is_empty());
            }
            assert!(directory.status.contains("1.json").unwrap());
            assert!(directory.status.contains("2.json").unwrap());
        }
        let notice = |event| EditorNotice {
            start: EditorStart(1),
            event,
        };
        assert_eq!(
            reader.read(&directory).unwrap(),
            [
                notice(EditorEvent::Disconnecting),
                notice(EditorEvent::Ended)
            ]
        );
        assert!(directory.status.names().unwrap().is_empty());

        // Complete, but no notice: it never becomes one.
        directory
            .status
            .create_file("3.json", b"{\"start\":")
            .unwrap();
        put(4, json!({"start": 1, "event": "ended"}));
        assert_eq!(
            reader.read(&directory).unwrap(),
            [notice(EditorEvent::Ended)]
        );
        assert!(directory.status.names().unwrap().is_empty());
    }

    /// Whatever has the name of a notice but is no regular file never becomes a notice, and it no
    /// longer keeps every later notice from being read (Q-3 of DBG1_WC4_REVIEW_R1.md). It is not
    /// followed: what a link names is neither read nor removed.
    #[test]
    fn what_is_no_file_is_passed_over_without_following_it() {
        let (temp, _id, directory) = session();
        let mut reader = NoticeReader::new();
        let status = directory.status.path().to_path_buf();
        // A complete notice outside, which a link names, and a directory outside.
        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let named = outside.join("notice.json");
        std::fs::write(&named, br#"{"start": 1, "event": "disconnecting"}"#).unwrap();
        std::fs::write(outside.join("kept"), b"").unwrap();

        // A directory with something in it.
        std::fs::create_dir(status.join("1.json")).unwrap();
        std::fs::write(status.join("1.json").join("inside"), b"").unwrap();
        // A link to a file, and one to a directory.
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(&named, status.join("2.json")).unwrap();
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .args([status.join("3.json"), outside.clone()])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&named, status.join("2.json")).unwrap();
            std::os::unix::fs::symlink(&outside, status.join("3.json")).unwrap();
        }
        directory
            .status
            .publish("4.json", &json!({"start": 1, "event": "ended"}))
            .unwrap();
        #[cfg(unix)]
        {
            // A named pipe, which nobody writes to.
            let path = std::ffi::CString::new(status.join("5.json").to_str().unwrap()).unwrap();
            // SAFETY: a valid path that nothing has yet.
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
            directory
                .status
                .publish("6.json", &json!({"start": 1, "event": "ended"}))
                .unwrap();
        }

        let ended = EditorNotice {
            start: EditorStart(1),
            event: EditorEvent::Ended,
        };
        let expected = if cfg!(unix) {
            vec![ended.clone(), ended]
        } else {
            vec![ended]
        };
        assert_eq!(reader.read(&directory).unwrap(), expected);
        assert!(directory.status.names().unwrap().is_empty());
        // What the links named is still there, and only the extension's notice was read.
        assert!(named.is_file());
        assert!(outside.join("kept").is_file());
        // The numbers go on after them.
        let next = if cfg!(unix) { 7 } else { 5 };
        directory
            .status
            .publish(
                &format!("{next}.json"),
                &json!({"start": 1, "event": "disconnecting"}),
            )
            .unwrap();
        assert_eq!(
            reader.read(&directory).unwrap(),
            [EditorNotice {
                start: EditorStart(1),
                event: EditorEvent::Disconnecting
            }]
        );
    }

    /// Keeps `path` from being read until the value is dropped.
    #[cfg(windows)]
    fn unreadable(path: &Path) -> impl Drop {
        use std::os::windows::fs::OpenOptionsExt as _;

        struct Kept(#[allow(dead_code)] std::fs::File);
        impl Drop for Kept {
            fn drop(&mut self) {}
        }
        Kept(
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap(),
        )
    }

    #[cfg(unix)]
    fn unreadable(path: &Path) -> impl Drop {
        use std::os::unix::fs::PermissionsExt as _;

        struct Restored(std::path::PathBuf);
        impl Drop for Restored {
            fn drop(&mut self) {
                std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        Restored(path.to_path_buf())
    }

    #[test]
    fn numbers_come_only_from_exact_names() {
        let names = [
            "10.lock",
            "2.lock",
            "02.lock",
            "0.lock",
            "x.lock",
            "1.json",
            "3.lock.tmp",
        ]
        .map(String::from);
        assert_eq!(numbers(&names, "lock"), [2, 10]);
        assert_eq!(numbers(&["1.request.json".into()], "request.json"), [1]);
    }

    #[test]
    fn the_hook_sees_one_flat_object_per_answer() {
        let ready = Ready {
            session: SessionId::random().unwrap(),
            adapter: AdapterInstanceId(1),
            generation: ExecutionGeneration(2),
            nonce: Nonce::random().unwrap(),
            answer: ReadyAnswer::Refused {
                message: "ending".into(),
            },
        };
        let value = serde_json::to_value(&ready).unwrap();
        assert_eq!(value["answer"], "refused");
        assert_eq!(value["generation"], 2);
        assert_eq!(serde_json::from_value::<Ready>(value).unwrap(), ready);
        assert!(!ready.answer.permits());

        // What `lldb_launch.py` reads of a permission.
        let file = |name: &str| FileReference {
            path: name.into(),
            device: 3,
            inode: 4,
        };
        let grant = Grant::Files {
            stdin: file("in"),
            stdout: file("out"),
            stderr: file("err"),
            cwd: "/contest".into(),
        };
        let ready = Ready {
            answer: ReadyAnswer::Launch { grant },
            ..ready
        };
        assert!(ready.answer.permits());
        let mut value = serde_json::to_value(&ready).unwrap();
        assert_eq!(value["answer"], "launch");
        assert_eq!(value["grant"]["kind"], "files");
        assert_eq!(
            value["grant"]["stdout"],
            json!({"path": "out", "device": 3, "inode": 4})
        );
        assert_eq!(value["grant"]["cwd"], "/contest");
        // Another kind is not taken for this one, nor for a refusal.
        value["grant"] = json!({"kind": "somethingNew"});
        assert!(serde_json::from_value::<Ready>(value).is_err());
    }

    /// Nothing is converted. The reason names both versions, because the way out depends on
    /// which side is older.
    #[test]
    fn a_session_of_another_version_is_not_interpreted() {
        let (_temp, id, directory) = session();
        let record = json!({"protocol": PROTOCOL, "session": id, "boot": "b"});
        for (version, named) in [
            (json!(1), "1"),
            (json!(PROTOCOL + 1), "3"),
            (json!("2"), "unknown"),
            (json!(null), "unknown"),
        ] {
            let mut other = record.clone();
            other["protocol"] = version;
            directory.root.publish(SESSION, &other).unwrap();
            assert_eq!(
                SessionRecord::read(&directory.root).unwrap_err(),
                format!(
                    "another version of atc made it (protocol {named}; this atc uses {PROTOCOL})"
                )
            );
            directory.root.remove_file(SESSION).unwrap();
        }
        directory.root.publish(SESSION, &record).unwrap();
        assert_eq!(SessionRecord::read(&directory.root).unwrap().boot, "b");
    }
}
