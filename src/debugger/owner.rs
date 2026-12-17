//! The owner of a session: it collects what happened, lets [`Session`] decide, and carries
//! the decisions out on its own thread.
//!
//! What it does is the same on every system; how it makes sure that nothing of a session runs any
//! more is not. On macOS it takes the word of a host that saw every process of its adapter end
//! (`standing`). On Windows it proves that with its own ledger, and lets a later atc judge what is
//! left with `reclaim` (`owner_windows.rs`, DBG1_WC3_DESIGN.md 20.9).

use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::adapter::Restarts;
use super::bridge::{
    self, AdapterEnd, AdapterResult, CLAIM, Claim, EditorEvent, EditorNotice, GenerationRequest,
    Go, LOST, Lost, NoticeReader, PROTOCOL, REQUEST, ReadyAnswer, Reply, Request, SESSION, STOP,
};
#[cfg(target_os = "macos")]
use super::bridge::{
    AdapterStarted, Failed, FileReference, Grant, GuardRecord, Launched, Left, SessionRecord,
    Unguarded,
};
use super::output::{OutputChunk, Outputs};
use super::platform::{self, EndEvidence, FileLock, is_locked};
#[cfg(target_os = "macos")]
use super::platform::{Sinks, guard, host};
use super::prepare::{self, Resolved, ToolPaths};
use super::requests::{self, Requests};
#[cfg(target_os = "macos")]
use super::session::Settled;
use super::session::{Action, Input, Limits, Session};
use super::store::{PrivateDir, SessionDir, Store};
use super::types::{
    AdapterInstanceId, Completion, DebuggerError, EditorInstanceId, EditorStart, EndReason, Event,
    ExecutionGeneration, Nonce, Reclaim, RequestNumber, SessionId, StartRequest, Stream,
};
#[cfg(target_os = "macos")]
use super::wording::SYSTEM;
use super::{adapter, editor};

#[cfg(windows)]
#[path = "owner_windows.rs"]
mod windows;

/// How often the files of the session are looked at.
const POLL: Duration = Duration::from_millis(20);

/// How long a host that started while the session ended may take to notice and leave.
const LATE_HOST_LIMIT: Duration = Duration::from_secs(5);

/// How long to wait for the recorded processes of a host that disappeared.
#[cfg(target_os = "macos")]
const RECHECK_LIMIT: Duration = Duration::from_secs(10);

/// How long to wait for another process that works on the state directory.
const STORE_LIMIT: Duration = Duration::from_secs(5);

/// How long a new session waits for an earlier one that is still being ended.
const EARLIER_LIMIT: Duration = Duration::from_secs(10);

const EARLIER_POLL: Duration = Duration::from_millis(100);

/// Prepares a session, publishes its request, and starts its owner.
///
/// Blocks while the program is built. `notify` receives notes for the user. Nothing is
/// left behind when this fails.
pub(crate) fn start(
    request: &StartRequest,
    is_cancelled: &dyn Fn() -> bool,
    notify: &mut dyn FnMut(&str),
) -> Result<SessionHandle, DebuggerError> {
    let kind = adapter::select(request.target.source.language())?;
    let (base, components) = crate::paths::debugger_state_location().map_err(io::Error::other)?;
    start_with(request, kind, &base, components, is_cancelled, notify)
}

/// [`start`] with `kind`, whatever `adapter::select` would choose, and the state directory in
/// `base`. Only `start` and tests use it: tests give their own state directory here.
fn start_with(
    request: &StartRequest,
    kind: adapter::AdapterKind,
    base: &std::path::Path,
    components: &'static [&'static str],
    is_cancelled: &dyn Fn() -> bool,
    notify: &mut dyn FnMut(&str),
) -> Result<SessionHandle, DebuggerError> {
    let resolved = prepare::resolve(request)?;
    // Paths that the tools cannot use are refused before anything is made (DBG1_WINDOWS_SPEC.md 7).
    let tools = prepare::tool_paths(&resolved)?;
    #[cfg(target_os = "macos")]
    for warning in adapter::check_environment(kind)? {
        notify(&warning);
    }
    #[cfg(windows)]
    let gdb = adapter::check_environment(kind, &request.runner.cpp_compiler, is_cancelled)?;
    #[cfg(windows)]
    gdb.warnings.iter().for_each(|warning| notify(warning));
    // Before anything is made: a configuration that is not supported is never let in (S-9).
    #[cfg(windows)]
    let account = windows::supported_account()?;
    let store = Store::open_at(base, components)?;
    #[cfg(windows)]
    windows::check_store_for_tools(&store)?;
    editor::check(
        &store.editors,
        &tools.contest_directory,
        platform::process_number_in_use,
        editor::is_installed,
    )
    .map_err(DebuggerError::Editor)?;

    #[cfg(target_os = "macos")]
    let (session, directory, locks) = begin(&store, EARLIER_LIMIT, is_cancelled, notify)?;
    #[cfg(windows)]
    let (session, directory, locks) =
        windows::begin(&store, &account, EARLIER_LIMIT, is_cancelled, notify)?;
    let checked = Checked {
        kind,
        resolved: &resolved,
        tools: &tools,
        #[cfg(windows)]
        gdb: gdb.record(),
    };
    let launch = prepare_session(
        request,
        &checked,
        &store,
        &session,
        &directory,
        is_cancelled,
        notify,
    );
    match launch {
        Ok(launch) => Ok(Owner::spawn(
            store,
            session,
            directory,
            locks,
            launch,
            Limits::default(),
        )?),
        Err(error) => {
            #[cfg(target_os = "macos")]
            let removed = {
                drop(directory);
                remove_session(&store, &session, locks)
            };
            // Nothing was permitted, so the record says that nothing was started.
            #[cfg(windows)]
            let removed = windows::remove_unused(&store, directory, locks);
            if let Err(error) = removed {
                notify(&format!(
                    "the files of the session could not be removed: {error}"
                ));
            }
            Err(error)
        }
    }
}

/// What a session is prepared with, once it was checked.
struct Checked<'a> {
    kind: adapter::AdapterKind,
    resolved: &'a Resolved,
    tools: &'a ToolPaths,
    /// The GDB that every host of the session starts, in the form for tools, and its checked file.
    #[cfg(windows)]
    gdb: adapter::GdbRecord,
}

/// Builds the program and publishes the request.
fn prepare_session(
    request: &StartRequest,
    checked: &Checked<'_>,
    store: &Store,
    session: &SessionId,
    directory: &SessionDir,
    is_cancelled: &dyn Fn() -> bool,
    notify: &mut dyn FnMut(&str),
) -> Result<Launch, DebuggerError> {
    let Checked {
        kind,
        resolved,
        tools,
        ..
    } = *checked;
    // The compiler holds this lock too. If this process is killed, the lock tells the next
    // session that the directory is still written to.
    #[cfg(target_os = "macos")]
    let build = FileLock::create_for_children(&directory.root.file(SessionDir::BUILD_LOCK))?;
    // A lock belongs to the process that took it on Windows: a free one says only that this atc is
    // gone, and the runner's job object ends its compiler with it.
    #[cfg(windows)]
    let build = FileLock::create(&directory.root.file(SessionDir::BUILD_LOCK))?;
    let prepared = prepare::materialize(request, resolved, tools, directory, is_cancelled)?;
    drop(build);
    directory.root.remove_file(SessionDir::BUILD_LOCK)?;

    prepared.notes.iter().for_each(|note| notify(note));
    if is_cancelled() {
        return Err(DebuggerError::Cancelled);
    }
    #[cfg(target_os = "macos")]
    let launch = Launch {
        adapter: kind,
        restarts: kind.restarts(),
        input: reference(&directory.root.file(SessionDir::INPUT))?,
        cwd: resolved.contest_directory.clone(),
    };
    #[cfg(windows)]
    let launch = Launch {
        adapter: kind,
        files: windows::HeldFiles::open(directory)?,
    };
    // Every host of the session starts this GDB, whatever `PATH` the editor gives it.
    #[cfg(windows)]
    directory.root.publish(adapter::GDB_RECORD, &checked.gdb)?;
    resolved.revalidate()?;
    let editor_request = editor_request(request, tools, kind, session, prepared.source_sha256);
    directory.root.publish(REQUEST, &editor_request)?;
    store
        .requests
        .publish(&format!("{session}.json"), &editor_request)?;
    Ok(launch)
}

/// The request names the paths as tools and the editor do (DBG1_WINDOWS_SPEC.md 7.1).
fn editor_request(
    request: &StartRequest,
    tools: &ToolPaths,
    kind: adapter::AdapterKind,
    session: &SessionId,
    source_sha256: String,
) -> Request {
    Request {
        protocol: PROTOCOL,
        session: session.clone(),
        name: format!(
            "atc: {} (Sample {})",
            request.target.source.file_name(),
            request.sample
        ),
        language: request.target.source.language().extension().to_owned(),
        adapter: kind.name().to_owned(),
        contest_directory: tools.contest_directory.clone(),
        source: tools.source.clone(),
        source_sha256,
    }
}

#[cfg(target_os = "macos")]
fn reference(path: &std::path::Path) -> io::Result<FileReference> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = std::fs::symlink_metadata(path)?;
    Ok(FileReference {
        path: path.to_path_buf(),
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

/// What the process that created a session holds while it uses it.
#[derive(Debug)]
struct Locks {
    /// `None` once the session is to end.
    owner: Option<FileLock>,
    /// Taken before [`Store::LOCK`] when a session is removed, and never waited for: others
    /// only look whether it is held. So the two cannot block each other.
    _files: FileLock,
}

type NewSession = (SessionId, SessionDir, Locks);

/// Cleans up, makes sure that no earlier session of this state directory can still have a
/// running process, and creates a new one. Waits at most for `limit` for an earlier session
/// that may be about to end.
#[cfg(target_os = "macos")]
fn begin(
    store: &Store,
    limit: Duration,
    is_cancelled: &dyn Fn() -> bool,
    notify: &mut dyn FnMut(&str),
) -> Result<NewSession, DebuggerError> {
    let deadline = Instant::now() + limit;
    let mut told = false;
    loop {
        let store_lock = lock_store(store, is_cancelled)?;
        let survey = sweep(store)?;
        let Some(obstacle) = survey.obstacle else {
            survey.notes.iter().for_each(|note| notify(note));
            return Ok(create(store)?);
        };
        drop(store_lock);
        if !obstacle.may_pass || Instant::now() >= deadline {
            return Err(DebuggerError::Busy(obstacle.reason));
        }
        if !std::mem::replace(&mut told, true) {
            notify("waiting for an earlier debug session to end");
        }
        std::thread::sleep(EARLIER_POLL);
    }
}

fn lock_store(store: &Store, is_cancelled: &dyn Fn() -> bool) -> Result<FileLock, DebuggerError> {
    FileLock::wait(&store.root.file(Store::LOCK), STORE_LIMIT, is_cancelled).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            DebuggerError::Busy(format!("the debugger is busy: {error}"))
        } else {
            error.into()
        }
    })
}

/// Creates the directory of a new session and locks it. The caller holds the store lock.
/// Nothing incomplete ever has the name of a session, and nothing unlocked has it when the
/// store lock is released, unless this process is ended in between.
///
/// The record in [`Store::live`] follows the directory, so an interruption never leaves a record
/// without its directory, and it exists before the request that lets anything of the session run.
#[cfg(target_os = "macos")]
fn create(store: &Store) -> io::Result<NewSession> {
    let session = SessionId::random()?;
    let created = session_record(&session).and_then(|record| {
        store.publish_session(&session, SESSION, &record)?;
        store.live.publish(&format!("{session}.json"), &record)?;
        lock_session(store, &session)
    });
    match created {
        Ok((directory, locks)) => Ok((session, directory, locks)),
        Err(error) => {
            let _ = discard(store, &session);
            Err(error)
        }
    }
}

/// Takes the locks of a session that was just published.
fn lock_session(store: &Store, session: &SessionId) -> io::Result<(SessionDir, Locks)> {
    let directory = SessionDir::open(&store.sessions, session)?;
    let locks = Locks {
        owner: Some(FileLock::take(&directory.owner_lock())?),
        _files: FileLock::take(&directory.root.file(SessionDir::FILES_LOCK))?,
    };
    Ok((directory, locks))
}

#[cfg(target_os = "macos")]
fn session_record(session: &SessionId) -> io::Result<SessionRecord> {
    Ok(SessionRecord {
        protocol: PROTOCOL,
        session: session.clone(),
        boot: platform::boot_session()?,
    })
}

/// Removes a session that is over. Waits for other processes, but not without a limit. Until
/// this process may remove the files, `locks` keeps the others from doing it.
#[cfg(target_os = "macos")]
fn remove_session(store: &Store, session: &SessionId, locks: Locks) -> Result<(), DebuggerError> {
    let _store_lock = lock_store(store, &|| false)?;
    drop(locks);
    Ok(discard(store, session)?)
}

/// Makes later sessions find `session` as one that is not confirmed to have ended, although
/// its files do not show that any more, or do not exist. `record` makes its record, if that is
/// gone too.
fn remember_lost_records<R: Serialize>(
    store: &Store,
    session: &SessionId,
    detail: String,
    record: impl FnOnce() -> io::Result<R>,
) -> Result<(), DebuggerError> {
    let store = store.reopen()?;
    let _store_lock = lock_store(&store, &|| false)?;
    let name = session.as_str();
    let is_there = store.sessions.contains(name)?;
    let root = if is_there {
        store.sessions.open_child(name)?
    } else {
        store.partial.create_child(name)?
    };
    if !root.contains(SESSION)? {
        root.publish(SESSION, &record()?)?;
    }
    root.publish(LOST, &Lost { detail })?;
    drop(root);
    if !is_there {
        store.partial.move_child(name, &store.sessions)?;
    }
    Ok(())
}

/// Removes a session whose processes are known not to run. The caller holds the store lock.
///
/// Its record in [`Store::live`] goes first: what an interruption leaves is then a directory,
/// which the next sweep looks at again, and never a record without its directory, which would
/// stop new sessions until the system restarts.
#[cfg(target_os = "macos")]
fn discard(store: &Store, session: &SessionId) -> io::Result<()> {
    let name = format!("{session}.json");
    store.requests.remove_file(&name)?;
    store.live.remove_file(&name)?;
    store.discard(session.as_str())
}

/// What a sweep left.
#[derive(Debug, Default, PartialEq, Eq)]
struct Survey {
    obstacle: Option<Obstacle>,
    /// What else is left of earlier sessions, for the user. It does not stop a new one.
    notes: Vec<String>,
}

/// An existing session whose program runs, or may run. No other one is started then.
#[derive(Debug, PartialEq, Eq)]
struct Obstacle {
    /// For the user, with what to do about it.
    reason: String,
    /// It is worth looking again.
    may_pass: bool,
}

/// Removes the sessions that are over. The caller holds the store lock.
#[cfg(target_os = "macos")]
fn sweep(store: &Store) -> io::Result<Survey> {
    let boot = platform::boot_session()?;
    let mut survey = Survey::default();
    for error in store.clear_partial()? {
        survey
            .notes
            .push(format!("files of an earlier session are left: {error}"));
    }
    for name in store.sessions.names()? {
        let Ok(session) = name.parse::<SessionId>() else {
            continue;
        };
        let path = store.sessions.file(&name);
        let obstacle = match classify(store, &session, &boot) {
            Earlier::Owned => Obstacle {
                reason: "another debug session is running; end it before starting a new one".into(),
                may_pass: false,
            },
            Earlier::Working(detail) => Obstacle {
                reason: format!(
                    "an earlier debug session has not ended yet: {detail}\n\
                     A new one can start as soon as nothing of it runs. {} They are in {}",
                    SYSTEM.how_to_recover(),
                    path.display()
                ),
                may_pass: true,
            },
            Earlier::Unconfirmed {
                detail,
                may_pass,
                after_restart,
            } => unconfirmed(&detail, may_pass, &after_restart, &path),
            Earlier::Building => {
                survey.notes.push(format!(
                    "an earlier debug session was kept (its build still runs): {}",
                    path.display()
                ));
                continue;
            }
            Earlier::Over { zombies } => {
                if zombies > 0 {
                    survey.notes.push(format!(
                        "warning: {zombies} ended process(es) of an earlier debug session {}; \
                         nothing of it runs",
                        SYSTEM.process_table()
                    ));
                }
                if let Err(error) = discard(store, &session) {
                    survey
                        .notes
                        .push(format!("files of an earlier session are left: {error}"));
                }
                continue;
            }
        };
        survey.add(obstacle);
    }
    for obstacle in sessions_without_files(store, &boot, &mut survey.notes)? {
        survey.add(obstacle);
    }
    for name in store.requests.names()? {
        let orphaned = name
            .strip_suffix(".json")
            .and_then(|name| name.parse::<SessionId>().ok())
            .is_some_and(|session| !store.sessions.contains(session.as_str()).unwrap_or(true));
        if orphaned {
            store.requests.remove_file(&name)?;
        }
    }
    Ok(survey)
}

#[cfg(target_os = "macos")]
impl Survey {
    fn add(&mut self, obstacle: Obstacle) {
        // Waiting for one of them is in vain if another one will not pass.
        if self
            .obstacle
            .as_ref()
            .is_none_or(|known| known.may_pass && !obstacle.may_pass)
        {
            self.obstacle = Some(obstacle);
        }
    }
}

/// A session that is not confirmed to have ended. Its files are in `path`.
#[cfg(target_os = "macos")]
fn unconfirmed(
    detail: &str,
    may_pass: bool,
    after_restart: &AfterRestart,
    path: &std::path::Path,
) -> Obstacle {
    Obstacle {
        reason: format!(
            "an earlier debug session is not confirmed to have ended, so its program may still \
             run: {detail}\n{}",
            match after_restart {
                AfterRestart::Removed =>
                    format!("{} They are in {}", SYSTEM.how_to_recover(), path.display()),
                AfterRestart::Kept => SYSTEM.how_to_remove(path),
            }
        ),
        may_pass,
    }
}

/// Sessions of this system whose directory is gone although their record in [`Store::live`] is
/// still there: something removed it from outside, maybe while its processes ran. Nothing can
/// show any more that they ended, so they stop new sessions until the system restarts. The
/// records of earlier systems are removed. The caller holds the store lock.
#[cfg(target_os = "macos")]
fn sessions_without_files(
    store: &Store,
    boot: &str,
    notes: &mut Vec<String>,
) -> io::Result<Vec<Obstacle>> {
    let mut obstacles = Vec::new();
    for name in store.live.names()? {
        let Some(session) = name
            .strip_suffix(".json")
            .and_then(|id| id.parse::<SessionId>().ok())
        else {
            continue;
        };
        // Its directory tells, also once the owner has made it again to say what was lost.
        if store.sessions.contains(session.as_str())? {
            continue;
        }
        let path = store.live.file(&name);
        let (detail, after_restart) = match SessionRecord::read_from(&store.live, &name) {
            Ok(record) if record.session != session => (
                "its record names another session".to_owned(),
                AfterRestart::Kept,
            ),
            Ok(record) if record.boot != boot => {
                if let Err(error) = store.live.remove_file(&name) {
                    notes.push(format!(
                        "the record of an earlier session is left: {}: {error}",
                        path.display()
                    ));
                }
                continue;
            }
            Ok(_) => (
                "its files disappeared before it was confirmed to have ended".to_owned(),
                AfterRestart::Removed,
            ),
            Err(detail) => (detail, AfterRestart::Kept),
        };
        obstacles.push(unconfirmed(&detail, false, &after_restart, &path));
    }
    Ok(obstacles)
}

/// What an existing session is. Only one that is [`Earlier::Over`] may be removed, and only
/// that one and [`Earlier::Building`] are known to have no running program.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
enum Earlier {
    Owned,
    /// It is being ended: its former owner, its adapter host, or another of its processes is
    /// known to run.
    Working(String),
    /// Its owner disappeared during the build, and the compiler still writes to it. It never
    /// started a program, and never will.
    Building,
    /// Nothing proves that its processes ended.
    Unconfirmed {
        detail: String,
        /// Another look can tell more.
        may_pass: bool,
        after_restart: AfterRestart,
    },
    /// Nothing of it runs. Ended processes can still be in the process table.
    Over {
        zombies: usize,
    },
}

/// What becomes of the files of an unconfirmed session once the system was restarted.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
enum AfterRestart {
    /// The next sweep recognizes a session of the earlier system and removes it.
    Removed,
    /// Nothing in it can be read that tells when it was made, for example because another
    /// version of atc made it.
    Kept,
}

#[cfg(target_os = "macos")]
fn classify(store: &Store, session: &SessionId, boot: &str) -> Earlier {
    let unconfirmed = |detail, after_restart| Earlier::Unconfirmed {
        detail,
        may_pass: false,
        after_restart,
    };
    let root = match store.sessions.open_child(session.as_str()) {
        Ok(root) => root,
        Err(error) => return unconfirmed(error.to_string(), AfterRestart::Kept),
    };
    // Before anything that depends on the version: every version locks this file.
    let owner = is_locked(&root.file(SessionDir::OWNER_LOCK));
    if matches!(owner, Ok(true)) {
        return Earlier::Owned;
    }
    match SessionRecord::read(&root) {
        Ok(record) if record.boot != boot => return Earlier::Over { zombies: 0 },
        Ok(_) => {}
        Err(detail) => return unconfirmed(detail, AfterRestart::Kept),
    }
    // Every file that is looked at from here on exists in every session, so a missing one is
    // an error like any other.
    let found = (|| {
        if let Some(lost) = root.read::<Lost>(LOST)? {
            return Ok(unconfirmed(lost.detail, AfterRestart::Removed));
        }
        owner?;
        if is_locked(&root.file(SessionDir::FILES_LOCK))? {
            return Ok(Earlier::Working("its atc process has not finished".into()));
        }
        // Except this one, which is gone when the build is done.
        match is_locked(&root.file(SessionDir::BUILD_LOCK)) {
            Ok(true) => return Ok(Earlier::Building),
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let directory = SessionDir::open(&store.sessions, session)?;
        Ok(match standing(&directory, Duration::ZERO, Duration::ZERO) {
            Standing::Gone { zombies } => Earlier::Over { zombies },
            Standing::Working(detail) => Earlier::Working(detail),
            Standing::Unconfirmed { detail, may_pass } => Earlier::Unconfirmed {
                detail,
                may_pass,
                after_restart: AfterRestart::Removed,
            },
        })
    })();
    found.unwrap_or_else(|error: io::Error| {
        let detail = format!("its files are incomplete or cannot be read: {error}");
        unconfirmed(detail, AfterRestart::Removed)
    })
}

/// What is known about the processes of a session without an owner.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
enum Standing {
    /// All of them are confirmed not to run. Ended ones can still be in the process table.
    Gone { zombies: usize },
    /// At least one is known to run.
    Working(String),
    Unconfirmed {
        detail: String,
        /// Another look can tell more.
        may_pass: bool,
    },
}

#[cfg(target_os = "macos")]
impl Standing {
    /// For what no later look can settle.
    fn unknown(detail: impl std::fmt::Display) -> Self {
        Self::Unconfirmed {
            detail: detail.to_string(),
            may_pass: false,
        }
    }
}

/// A free adapter lock is not enough. Its host must have recorded that it saw everything end,
/// or every process that it and its hook recorded must turn out not to run now.
#[cfg(target_os = "macos")]
fn standing(directory: &SessionDir, host_limit: Duration, recheck_limit: Duration) -> Standing {
    let locks = match directory.adapters.names() {
        Ok(names) => bridge::numbers(&names, "lock"),
        Err(error) => return Standing::unknown(error),
    };
    let deadline = Instant::now() + host_limit;
    let mut zombies = 0;
    let mut unconfirmed = None;
    for adapter in locks.into_iter().map(AdapterInstanceId) {
        let lock = directory.adapters.file(&bridge::adapter_lock(adapter));
        let found = loop {
            match is_locked(&lock) {
                Ok(false) => break adapter_standing(directory, adapter, recheck_limit),
                Ok(true) if Instant::now() < deadline => std::thread::sleep(POLL),
                Ok(true) => {
                    break Standing::Working("its debug adapter host has not finished".into());
                }
                Err(error) => break Standing::unknown(error),
            }
        };
        match found {
            Standing::Gone { zombies: more } => zombies += more,
            Standing::Working(_) => return found,
            Standing::Unconfirmed { .. } => {
                unconfirmed.get_or_insert(found);
            }
        }
    }
    unconfirmed.unwrap_or(Standing::Gone { zombies })
}

/// The processes of one adapter whose host is gone.
#[cfg(target_os = "macos")]
fn adapter_standing(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    recheck_limit: Duration,
) -> Standing {
    let files = &directory.adapters;
    let started = files.read::<AdapterStarted>(&bridge::numbered(adapter.0, "started"));
    let result = files.read::<AdapterResult>(&bridge::numbered(adapter.0, "result"));
    let (started, result) = match (started, result) {
        (Ok(started), Ok(result)) => (started, result),
        (Err(error), _) | (_, Err(error)) => return Standing::unknown(error),
    };
    // A host starts nothing before it publishes this, and not at all without an owner.
    let Some(started) = started else {
        return Standing::Gone { zombies: 0 };
    };
    // The host already waited. What it left can have ended since.
    let (left, limit) = match result.filter(|result| result.nonce == started.nonce) {
        Some(result) if platform::host_proved_end(&result) => {
            return Standing::Gone {
                zombies: result.left.zombies.len(),
            };
        }
        Some(AdapterResult { left, .. }) => (left, Duration::ZERO),
        None => (Left::default(), recheck_limit),
    };
    let remaining = platform::wait_until_gone(directory, adapter, &left.running, limit);
    if remaining.runs() {
        Standing::Working(remaining.describe())
    } else if !left.unclear.is_empty() {
        Standing::unknown(left.unclear.join("; "))
    } else if remaining.is_gone() {
        Standing::Gone {
            zombies: remaining.zombies().len(),
        }
    } else {
        Standing::Unconfirmed {
            detail: remaining.describe(),
            may_pass: !remaining.is_settled(),
        }
    }
}

/// What every generation of a session is started with.
#[cfg(target_os = "macos")]
#[derive(Debug)]
struct Launch {
    adapter: adapter::AdapterKind,
    /// Of this adapter.
    restarts: Restarts,
    input: FileReference,
    cwd: std::path::PathBuf,
}

/// What every generation of a session is started with. The program finds its input and the
/// program itself by their paths; that they stay what was prepared is kept by holding them.
#[cfg(windows)]
#[derive(Debug)]
struct Launch {
    adapter: adapter::AdapterKind,
    files: windows::HeldFiles,
}

impl Launch {
    #[cfg(target_os = "macos")]
    fn restarts(&self) -> Restarts {
        self.restarts
    }

    #[cfg(windows)]
    fn restarts(&self) -> Restarts {
        self.adapter.restarts()
    }
}

enum Command {
    End { force: bool },
}

/// A running session. Dropping it ends the session and waits until that is done.
pub(crate) struct SessionHandle {
    commands: Sender<Command>,
    events: Receiver<Event>,
    outputs: Arc<Outputs>,
    thread: Option<JoinHandle<()>>,
}

/// Ends a session from another thread.
#[derive(Clone)]
pub(crate) struct EndHandle(Sender<Command>);

impl EndHandle {
    /// Asks the editor to end the debug session; it is ended without the editor when that
    /// takes too long.
    pub(crate) fn end(&self) {
        let _ = self.0.send(Command::End { force: false });
    }

    /// Ends the adapter and the program now, without the editor.
    pub(crate) fn force(&self) {
        let _ = self.0.send(Command::End { force: true });
    }
}

impl SessionHandle {
    pub(crate) fn end_handle(&self) -> EndHandle {
        EndHandle(self.commands.clone())
    }

    /// The next event, or `None` after `timeout`. [`Event::Completed`] is the last one.
    pub(crate) fn next_event(&self, timeout: Duration) -> Option<Event> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            // The owner always completes; this covers a panic in it.
            Err(RecvTimeoutError::Disconnected) => Some(Event::Completed(Completion {
                reason: EndReason::Failed("the debug session stopped unexpectedly".into()),
                reclaim: Reclaim::Unconfirmed {
                    directory: None,
                    detail: "the owner of the session ended without a result".into(),
                },
            })),
        }
    }

    /// A copy of at most `max` retained bytes from `offset`. `None` when the output of this
    /// generation is not retained.
    pub(crate) fn output(
        &self,
        generation: ExecutionGeneration,
        stream: Stream,
        offset: usize,
        max: usize,
    ) -> Option<OutputChunk> {
        Some(
            self.outputs
                .get(generation)?
                .stream(stream)
                .read_from(offset, max),
        )
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::End { force: true });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Owner {
    store: Store,
    id: SessionId,
    directory: SessionDir,
    locks: Locks,
    launch: Launch,
    state: Session,
    commands: Receiver<Command>,
    events: Sender<Event>,
    outputs: Arc<Outputs>,
    #[cfg(target_os = "macos")]
    sinks: Option<(ExecutionGeneration, Sinks)>,
    /// The jobs, the ledger, and the permissions of a session on Windows.
    #[cfg(windows)]
    windows: windows::State,
    notices: NoticeReader,
    claimed: bool,
    replies_seen: Vec<String>,
    adapters: Vec<KnownAdapter>,
    requests: Requests,
    /// The records in `gen/` that tell which programs were started: those that this owner
    /// acted on.
    launches: Vec<String>,
    /// How long the session gives a launch (`Limits::launch`). A host whose program is still
    /// being created waits for it as long, and so does the owner for that host.
    #[cfg(target_os = "macos")]
    launch_limit: Duration,
}

struct KnownAdapter {
    id: AdapterInstanceId,
    nonce: Nonce,
    start: EditorStart,
    finished: bool,
    /// What its host recorded of its own account.
    #[cfg(windows)]
    account: platform::Account,
}

/// An adapter whose host released its lock, and what the host had recorded.
struct Finished {
    id: AdapterInstanceId,
    start: EditorStart,
    recorded: Option<AdapterEnd>,
}

impl Owner {
    fn spawn(
        store: Store,
        id: SessionId,
        directory: SessionDir,
        locks: Locks,
        launch: Launch,
        limits: Limits,
    ) -> io::Result<SessionHandle> {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let outputs = Arc::new(Outputs::default());
        #[cfg(windows)]
        let windows = windows::State::new(&directory)?;
        let _ = event_tx.send(Event::Published);
        #[cfg(target_os = "macos")]
        let launch_limit = limits.launch;
        let owner = Self {
            store,
            state: Session::new(id.clone(), limits, launch.restarts(), Instant::now()),
            id,
            directory,
            locks,
            launch,
            commands: command_rx,
            events: event_tx,
            outputs: Arc::clone(&outputs),
            #[cfg(target_os = "macos")]
            sinks: None,
            #[cfg(windows)]
            windows,
            notices: NoticeReader::new(),
            claimed: false,
            replies_seen: Vec::new(),
            adapters: Vec::new(),
            requests: Requests::default(),
            launches: Vec::new(),
            #[cfg(target_os = "macos")]
            launch_limit,
        };
        let thread = std::thread::Builder::new()
            .name("debugger-session".into())
            .spawn(move || owner.run())?;
        Ok(SessionHandle {
            commands: command_tx,
            events: event_rx,
            outputs,
            thread: Some(thread),
        })
    }

    fn run(mut self) {
        loop {
            let mut inputs = VecDeque::new();
            while let Ok(Command::End { force }) = self.commands.try_recv() {
                inputs.push_back(Input::End { force });
            }
            if let Err(error) = self.collect(&mut inputs) {
                inputs.push_back(requests::files_unusable(&error));
            }
            inputs.push_back(Input::Tick);
            while let Some(input) = inputs.pop_front() {
                for action in self.state.handle(input, Instant::now()) {
                    if let Action::Finish(reason) = action {
                        return self.finish(reason);
                    }
                    if let Err(failed) = self.perform(action) {
                        inputs.push_front(failed);
                    }
                }
            }
            // A command ends the pause early.
            if let Ok(Command::End { force }) = self.commands.recv_timeout(POLL) {
                for action in self.state.handle(Input::End { force }, Instant::now()) {
                    if let Action::Finish(reason) = action {
                        return self.finish(reason);
                    }
                    let _ = self.perform(action);
                }
            }
        }
    }

    /// Reads what the editor, the host, and the hook wrote since the last time.
    fn collect(&mut self, inputs: &mut VecDeque<Input>) -> io::Result<()> {
        // What the editor says is read first and handled after its causes: it reports a
        // failure of the adapter, the hook, or the guard only after that happened.
        let notices = self.notices.read(&self.directory)?;
        let adapters_from = inputs.len();
        let finished = self.collect_adapters(inputs)?;
        // A host registers only after it read the claim, so the claim is looked for after the
        // adapters: it is then never missing next to the first of them. The session hears of it
        // first, because it ignores a claim that comes after an adapter.
        self.collect_claim(inputs, adapters_from)?;
        // The editor writes a notice before it acts on the adapter, so the reason why an adapter
        // ended can only have been written by now. What came after its end is in there too.
        let late = match finished.is_empty() {
            true => Vec::new(),
            false => self.notices.read(&self.directory)?,
        };
        self.collect_settling(inputs);
        self.collect_launch(inputs)?;
        #[cfg(windows)]
        self.end_programs_left_running();
        // A host that disappeared takes the program with it. What the editor then says about the
        // program is not how that ended by itself.
        let (lost, finished) = finished
            .into_iter()
            .map(|adapter| self.judge(adapter, notices.iter().chain(&late)))
            .partition::<Vec<_>, _>(|input| {
                matches!(input, Input::AdapterFinished { end: None, .. })
            });
        inputs.extend(lost);
        // But a Restart is announced before the hook runs again.
        inputs.extend(notices.into_iter().map(|notice| self.notice(notice)));

        // At most one, and it is handled before the next look: only the session counts them.
        let request = self
            .requests
            .read(&self.directory, &self.state, Instant::now());
        inputs.extend(request);
        // Nothing follows the end of a host. It was looked at before the files of the hook, so
        // none of them is missed.
        let late = late.into_iter().map(|notice| self.notice(notice));
        match self.launch.restarts() {
            // The editor announced the Restart before it ended the adapter, and the end must not
            // be taken for the end of the session.
            Restarts::NewAdapter => inputs.extend(late.chain(finished)),
            // The adapter is not replaced, so its end is the end of the session: what the
            // editor wrote meanwhile changes nothing, as when it is read after the end.
            Restarts::WithinAdapter => inputs.extend(finished.into_iter().chain(late)),
        }
        Ok(())
    }

    /// Looks for the claim, or else for refusals, until the session is claimed. A claim goes in
    /// before what was collected from `at` on.
    fn collect_claim(&mut self, inputs: &mut VecDeque<Input>, at: usize) -> io::Result<()> {
        if self.claimed {
            return Ok(());
        }
        let directory = &self.directory;
        if let Some(claim) = directory.root.read::<Claim>(CLAIM)?
            && claim.session == self.id
        {
            self.claimed = true;
            // What ended an adapter is judged with the editor that claimed the session, held
            // from now on (C-6 of DBG1_WC3_DESIGN.md 20.9).
            #[cfg(windows)]
            self.windows
                .hold_editor(&self.store, &self.directory, &claim);
            self.store
                .requests
                .remove_file(&format!("{}.json", self.id))?;
            inputs.insert(at, Input::Claimed);
        } else {
            for name in directory.replies.names()? {
                if name.ends_with(".json") && !self.replies_seen.contains(&name) {
                    if let Ok(Some(reply)) = directory.replies.read::<Reply>(&name) {
                        inputs.push_back(Input::Refused(reply.message));
                    }
                    self.replies_seen.push(name);
                }
            }
        }
        Ok(())
    }

    fn notice(&self, notice: EditorNotice) -> Input {
        match notice.event {
            EditorEvent::Exited {
                restarts,
                exit_code,
            } if adapter::lost_its_program(self.launch.adapter, exit_code) => Input::ProgramLost {
                start: notice.start,
                restarts,
            },
            _ => Input::Notice(notice),
        }
    }

    /// Lets the system judge how an adapter ended. `notices` were read after it had ended and
    /// are not handled yet.
    fn judge<'a>(
        &self,
        adapter: Finished,
        mut notices: impl Iterator<Item = &'a EditorNotice>,
    ) -> Input {
        // Only what the editor says before it ends an adapter. That its debug session is over
        // (`Ended`) comes after the adapter is gone, however that happened.
        // The adapter may have registered in this same look, so that what the editor said about
        // it before is still kept for it.
        let is_dismissed = self.state.is_dismissed(adapter.id)
            || self.state.is_dismissed_early(adapter.start)
            || notices.any(|notice| {
                let dismisses = matches!(
                    notice.event,
                    EditorEvent::Disconnecting | EditorEvent::RestartRequested { .. }
                );
                notice.start == adapter.start && dismisses
            });
        // The host watches the editor itself.
        #[cfg(target_os = "macos")]
        let editor = None;
        // The editor is waited for (at most `EDITOR_LIMIT`) only where its end can matter: an end
        // that it announced is judged before it is asked (DBG1_WC3_DESIGN.md 9.2, rows 1 to 4).
        #[cfg(windows)]
        let editor = (!is_dismissed).then(|| self.windows.editor_state());
        Input::AdapterFinished {
            adapter: adapter.id,
            end: platform::judge_end(EndEvidence {
                recorded: adapter.recorded,
                is_dismissed,
                editor,
            }),
        }
    }

    /// Looks at the adapters that others have replaced. Nothing is waited for here.
    #[cfg(target_os = "macos")]
    fn collect_settling(&self, inputs: &mut VecDeque<Input>) {
        for &adapter in self.state.settling() {
            let lock = self.directory.adapters.file(&bridge::adapter_lock(adapter));
            let found = match is_locked(&lock) {
                Ok(true) => continue,
                Ok(false) => adapter_standing(&self.directory, adapter, Duration::ZERO),
                Err(error) => Standing::unknown(error),
            };
            let found = match found {
                Standing::Gone { .. } => Settled::Gone,
                Standing::Unconfirmed {
                    detail,
                    may_pass: false,
                } => Settled::Never(detail),
                Standing::Working(_) | Standing::Unconfirmed { .. } => continue,
            };
            inputs.push_back(Input::Settled { adapter, found });
        }
    }

    /// Reports new adapters and returns the ended ones.
    fn collect_adapters(&mut self, inputs: &mut VecDeque<Input>) -> io::Result<Vec<Finished>> {
        self.collect_registration(inputs)?;
        let files = &self.directory.adapters;
        let mut finished = Vec::new();
        for adapter in self.adapters.iter_mut().filter(|adapter| !adapter.finished) {
            if !is_locked(&files.file(&bridge::adapter_lock(adapter.id)))? {
                adapter.finished = true;
                let result = files
                    .read::<AdapterResult>(&bridge::numbered(adapter.id.0, "result"))
                    .unwrap_or_default();
                finished.push(Finished {
                    id: adapter.id,
                    start: adapter.start,
                    recorded: result
                        .filter(|result| result.nonce == adapter.nonce)
                        .map(|result| result.end),
                });
            }
        }
        Ok(finished)
    }

    /// Reports the next adapter once its host registered.
    #[cfg(target_os = "macos")]
    fn collect_registration(&mut self, inputs: &mut VecDeque<Input>) -> io::Result<()> {
        let next = AdapterInstanceId(self.adapters.len() as u32 + 1);
        if let Some(started) = requests::registration(&self.directory, &self.state, next)? {
            self.adapters.push(KnownAdapter {
                id: next,
                nonce: started.nonce.clone(),
                start: started.start,
                finished: false,
            });
            inputs.push_back(Input::AdapterStarted {
                adapter: next,
                nonce: started.nonce,
                start: started.start,
            });
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn collect_launch(&self, inputs: &mut VecDeque<Input>) -> io::Result<()> {
        let files = &self.directory.generations;
        if let Some((generation, starting)) = self.state.launching() {
            let name = |kind| bridge::numbered(generation.0, kind);
            if starting {
                if let Some(launched) = files.read::<Launched>(&name("launched"))? {
                    inputs.push_back(Input::Launched {
                        generation,
                        nonce: launched.nonce,
                        pid: launched.process.pid,
                    });
                }
                if let Some(guard) = files.read::<GuardRecord>(&name("guard"))? {
                    inputs.push_back(Input::Guarded {
                        generation,
                        nonce: guard.nonce,
                    });
                }
            }
            if let Some(failed) = files.read::<Failed>(&name("failed"))? {
                inputs.push_back(Input::LaunchFailed {
                    generation,
                    nonce: failed.nonce,
                    message: failed.message,
                });
            }
            if let Some(unguarded) = files.read::<Unguarded>(&name("unguarded"))? {
                inputs.push_back(Input::Unguarded {
                    generation,
                    nonce: unguarded.nonce,
                });
            }
        }
        if let Some((generation, sinks)) = &self.sinks
            && self.state.connecting() == Some(*generation)
            && sinks.connected()
        {
            inputs.push_back(Input::StreamsConnected {
                generation: *generation,
            });
        }
        Ok(())
    }

    /// Carries out one decision. `Err` is what to tell the session about a failure.
    fn perform(&mut self, action: Action) -> Result<(), Input> {
        let failed = |error: io::Error| {
            Input::Failed(format!(
                "the files of the debug session cannot be written: {error}"
            ))
        };
        match action {
            Action::Prepare(request) => {
                let generation = request.generation;
                if let Err(error) = self.prepare(&request) {
                    #[cfg(target_os = "macos")]
                    let message = format!("the output streams could not be prepared: {error}");
                    #[cfg(windows)]
                    let message = format!("the run could not be prepared: {error}");
                    let _ = self.answer(
                        RequestNumber(generation.0),
                        &request,
                        ReadyAnswer::Refused {
                            message: message.clone(),
                        },
                    );
                    return Err(Input::PreparationFailed {
                        generation,
                        message,
                    });
                }
            }
            Action::Refuse {
                number,
                request,
                message,
            } => {
                self.answer(number, &request, ReadyAnswer::Refused { message })
                    .map_err(failed)?;
            }
            #[cfg(target_os = "macos")]
            Action::Expire(generation) => {
                if let Some((_, sinks)) = self.sinks.take_if(|(current, _)| *current == generation)
                {
                    sinks.finish();
                }
            }
            // Its readers are finished now; its job is ended once nothing may start in it any
            // more, before the next generation or at the end of the session.
            #[cfg(windows)]
            Action::Expire(generation) => self.windows.expire(generation),
            #[cfg(target_os = "macos")]
            Action::Proceed { generation, nonce } => {
                // Both streams are connected, so nobody needs the names any more.
                if let Some((_, sinks)) = &self.sinks {
                    sinks.unlink();
                }
                self.remember_launch(generation, &["launched", "guard"]);
                self.go(generation, nonce, true, String::new())
                    .map_err(failed)?;
            }
            // The program was found in the job of its adapter instead of a guard.
            #[cfg(windows)]
            Action::Proceed { generation, nonce } => {
                self.remember_launch(generation, &["launched"]);
                self.go(generation, nonce, true, String::new())
                    .map_err(failed)?;
            }
            Action::Deny {
                generation,
                nonce,
                message,
            } => {
                // The hook also gives up by itself when no answer comes.
                let _ = self.go(generation, nonce, false, message);
            }
            Action::AskEditorToStop => {
                // Without this file the session ends all the same, only not through the editor.
                let _ = self.directory.root.publish(STOP, &serde_json::json!({}));
                let _ = self
                    .store
                    .requests
                    .remove_file(&format!("{}.json", self.id));
            }
            Action::ReleaseOwnership => self.locks.owner = None,
            Action::Notify(event) => {
                let _ = self.events.send(event);
            }
            Action::Finish(_) => unreachable!("the caller handles the end"),
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn prepare(&mut self, request: &GenerationRequest) -> io::Result<()> {
        let output = self.outputs.add(request.generation);
        let sinks = Sinks::create(&self.directory.io, request.generation, &output)?;
        let grant = Grant::Files {
            stdin: self.launch.input.clone(),
            stdout: sinks.reference(Stream::Stdout),
            stderr: sinks.reference(Stream::Stderr),
            cwd: self.launch.cwd.clone(),
        };
        let number = RequestNumber(request.generation.0);
        self.answer(number, request, ReadyAnswer::Launch { grant })?;
        self.remember_launch(request.generation, &["request", "ready"]);
        self.sinks = Some((request.generation, sinks));
        Ok(())
    }

    fn answer(
        &self,
        number: RequestNumber,
        request: &GenerationRequest,
        answer: ReadyAnswer,
    ) -> io::Result<()> {
        requests::answer(&self.directory, &self.id, number, request, answer)
    }

    fn go(
        &self,
        generation: ExecutionGeneration,
        nonce: Nonce,
        proceed: bool,
        message: String,
    ) -> io::Result<()> {
        self.directory.generations.publish(
            &bridge::numbered(generation.0, "go"),
            &Go {
                nonce,
                proceed,
                message,
            },
        )
    }

    fn remember_launch(&mut self, generation: ExecutionGeneration, kinds: &[&str]) {
        self.launches.extend(
            kinds
                .iter()
                .map(|kind| bridge::numbered(generation.0, kind)),
        );
    }

    /// Looks for the records that this owner knows. Nothing removes one while the session
    /// exists, so a missing one was lost, and what is left tells too little.
    fn check_records(&self) -> io::Result<()> {
        let directory = SessionDir::open(&self.store.sessions, &self.id)?;
        let check = |files: &PrivateDir, name: String| match files.contains(&name)? {
            true => Ok(()),
            false => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} does not exist", files.file(&name).display()),
            )),
        };
        check(&directory.root, SESSION.into())?;
        for adapter in &self.adapters {
            check(&directory.adapters, bridge::adapter_lock(adapter.id))?;
            check(
                &directory.adapters,
                bridge::numbered(adapter.id.0, "started"),
            )?;
        }
        for name in &self.launches {
            check(&directory.generations, name.clone())?;
        }
        Ok(())
    }

    /// How long the hosts may still take to finish. A host whose program is still being created
    /// waits for the launch hook until the time for the launch is over, and then needs as long as
    /// for any end (R3-1 of DBG1_REVIEW_R3.md). Without such a program, [`LATE_HOST_LIMIT`].
    #[cfg(target_os = "macos")]
    fn late_host_limit(&self) -> Duration {
        let launch = self
            .adapters
            .iter()
            .map(|adapter| platform::launch_left(&self.directory, adapter.id, self.launch_limit))
            .max()
            .unwrap_or_default();
        if launch.is_zero() {
            LATE_HOST_LIMIT
        } else {
            LATE_HOST_LIMIT.max(launch.saturating_add(platform::host::AFTER_LAUNCH))
        }
    }

    #[cfg(target_os = "macos")]
    fn finish(mut self, reason: EndReason) {
        // The session already asked for both; a host must never find a live owner here.
        self.sinks = None;
        self.locks.owner = None;
        let standing = standing(&self.directory, self.late_host_limit(), RECHECK_LIMIT);
        // Looked at last: what is still there now was there before.
        let lost = self
            .check_records()
            .err()
            .map(|error| format!("records of the session disappeared: {error}"));
        let Self {
            store,
            id,
            directory,
            locks,
            events,
            ..
        } = self;
        drop(directory);

        let kept = Some(store.sessions.file(id.as_str()));
        let reclaim = match (standing, lost) {
            (Standing::Gone { zombies }, None) => match remove_session(&store, &id, locks) {
                Ok(()) if zombies == 0 => Reclaim::Reclaimed,
                removed => Reclaim::ReclaimedWithWarning {
                    zombies,
                    files: removed.err().map(|error| error.to_string()),
                },
            },
            (Standing::Working(detail) | Standing::Unconfirmed { detail, .. }, None) => {
                drop(locks);
                Reclaim::Unconfirmed {
                    directory: kept,
                    detail,
                }
            }
            (standing, Some(lost)) => {
                let detail = match standing {
                    Standing::Working(detail) => format!("{detail}; {lost}"),
                    _ => lost,
                };
                let remembered =
                    remember_lost_records(&store, &id, detail.clone(), || session_record(&id));
                drop(locks);
                Reclaim::Unconfirmed {
                    directory: kept.filter(|_| remembered.is_ok()),
                    detail,
                }
            }
        };
        let _ = events.send(Event::Completed(Completion { reason, reclaim }));
    }
}

/// Tells an editor extension whether a session can be claimed, and if not, why.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum Check {
    Ready { protocol: u32 },
    Rejected { protocol: u32, message: String },
}

/// The JSON answer of `atc debugger check`.
pub(crate) fn check_request(session: &SessionId) -> String {
    let claimable = Store::open()
        .map_err(|error| format!("the debugger state cannot be read: {error}"))
        .and_then(|store| claimable(&store, session));
    let answer = match claimable {
        Ok(()) => Check::Ready { protocol: PROTOCOL },
        Err(message) => Check::Rejected {
            protocol: PROTOCOL,
            message,
        },
    };
    serde_json::to_string(&answer).expect("strings and numbers serialize")
}

/// Tells an editor extension where the state directory of the debugger is, or why it cannot be used.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum State {
    Ready {
        protocol: u32,
        directory: std::path::PathBuf,
    },
    Rejected {
        protocol: u32,
        message: String,
    },
}

/// The JSON answer of `atc debugger state`. It opens the state directory as every other command of
/// the debugger does: what is missing is created, and what is there is checked and never repaired.
/// On Windows the extension takes the directory from this answer and does not decide the place, the
/// creation, or the access itself, which Node.js cannot check (DBG1_WINDOWS_SPEC.md 8.1).
pub(crate) fn state_answer() -> String {
    let directory = Store::open()
        .map_err(|error| format!("the debugger state cannot be used: {error}"))
        .and_then(|store| reported_state(&store));
    let answer = match directory {
        Ok(directory) => State::Ready {
            protocol: PROTOCOL,
            directory,
        },
        Err(message) => State::Rejected {
            protocol: PROTOCOL,
            message,
        },
    };
    serde_json::to_string(&answer).expect("strings and numbers serialize")
}

/// The state directory as the extension is to name it.
#[cfg(target_os = "macos")]
fn reported_state(store: &Store) -> Result<std::path::PathBuf, String> {
    Ok(store.root.path().to_path_buf())
}

/// The state directory as the extension is to name it: in the form for tools, which is the form that
/// the extension's `realpathSync.native` gives and the one that GDB is given.
#[cfg(windows)]
fn reported_state(store: &Store) -> Result<std::path::PathBuf, String> {
    windows::state_directory(store)
}

fn claimable(store: &Store, session: &SessionId) -> Result<(), String> {
    let unreadable = |error: io::Error| format!("the session cannot be read: {error}");
    let directory = SessionDir::open(&store.sessions, session).map_err(unreadable)?;
    let request = bridge::checked_request(&directory).map_err(|refusal| refusal.0)?;
    if !is_locked(&directory.owner_lock()).map_err(unreadable)? {
        return Err("the atc process that made the request has ended".into());
    }
    // The editor runs this, so it runs with the account of the editor (S-9).
    #[cfg(windows)]
    windows::check_account(&directory, platform::Account::current())?;
    prepare::check_unchanged(&request.source, &request.source_sha256)
}

/// Runs a debug adapter for an editor window. Standard input and output carry the debug
/// protocol of the adapter.
pub(crate) fn adapter_host(
    session: &SessionId,
    instance: &EditorInstanceId,
    start: EditorStart,
) -> io::Result<u8> {
    #[cfg(target_os = "macos")]
    return host::run(session, instance, start);
    #[cfg(windows)]
    return windows::adapter_host(session, instance, start);
}

/// Joins and guards the process group of a program. Does not return on success.
#[cfg(target_os = "macos")]
pub(crate) fn group_guard(
    session: SessionId,
    generation: ExecutionGeneration,
    nonce: Nonce,
    pid: i32,
    start_seconds: u64,
    start_microseconds: u64,
) -> io::Result<()> {
    guard::run(&guard::Arguments {
        session,
        generation,
        nonce,
        program: bridge::ProcessId {
            pid,
            start_seconds,
            start_microseconds,
        },
    })
}

#[cfg(all(test, target_os = "macos"))]
#[path = "owner_tests.rs"]
mod tests;
