//! The owner of a session: it collects what happened, lets [`Session`] decide, and carries
//! the decisions out on its own thread.

use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::bridge::{
    self, AdapterResult, AdapterStarted, CLAIM, Claim, EditorNotice, Failed, FileReference,
    GenerationRequest, Go, GuardRecord, LOST, Launched, Left, Lost, NoticeReader, PROTOCOL,
    REQUEST, Ready, ReadyAnswer, Reply, Request, SESSION, STOP, SessionRecord, Unguarded,
};
use super::output::{GenerationOutput, OutputChunk};
use super::platform::{self, FileLock, Sinks, guard, host, is_locked};
use super::prepare::{self, Resolved};
use super::session::{Action, Input, Limits, Session};
use super::store::{PrivateDir, SessionDir, Store};
use super::types::{
    AdapterInstanceId, Completion, DebuggerError, EditorInstanceId, EndReason, Event,
    ExecutionGeneration, HOW_TO_RECOVER, Nonce, Reclaim, SessionId, StartRequest, Stream,
};
use super::{adapter, editor};

/// How often the files of the session are looked at.
const POLL: Duration = Duration::from_millis(20);

/// Generations whose output stays available: the current one and the one before it.
const RETAINED_GENERATIONS: usize = 2;

/// How long a host that started while the session ended may take to notice and leave.
const LATE_HOST_LIMIT: Duration = Duration::from_secs(5);

/// How long to wait for the recorded processes of a host that disappeared.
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
    let resolved = prepare::resolve(request)?;
    for warning in adapter::check_environment(kind)? {
        notify(&warning);
    }
    let store = Store::open()?;
    editor::check(
        &store.editors,
        &resolved.contest_directory,
        platform::process_number_in_use,
        editor::is_installed,
    )
    .map_err(DebuggerError::Editor)?;

    let (session, directory, locks) = begin(&store, EARLIER_LIMIT, is_cancelled, notify)?;
    let launch = prepare_session(
        request,
        kind,
        &resolved,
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
            drop(directory);
            if let Err(error) = remove_session(&store, &session, locks) {
                notify(&format!(
                    "the files of the session could not be removed: {error}"
                ));
            }
            Err(error)
        }
    }
}

/// Builds the program and publishes the request.
#[allow(clippy::too_many_arguments)]
fn prepare_session(
    request: &StartRequest,
    kind: adapter::AdapterKind,
    resolved: &Resolved,
    store: &Store,
    session: &SessionId,
    directory: &SessionDir,
    is_cancelled: &dyn Fn() -> bool,
    notify: &mut dyn FnMut(&str),
) -> Result<Launch, DebuggerError> {
    // The compiler holds this lock too. If this process is killed, the lock tells the next
    // session that the directory is still written to.
    let build = FileLock::create_for_children(&directory.root.file(SessionDir::BUILD_LOCK))?;
    let prepared = prepare::materialize(request, resolved, directory, is_cancelled)?;
    drop(build);
    directory.root.remove_file(SessionDir::BUILD_LOCK)?;

    prepared.notes.iter().for_each(|note| notify(note));
    if is_cancelled() {
        return Err(DebuggerError::Cancelled);
    }
    let launch = Launch {
        adapter: kind,
        input: reference(&directory.root.file(SessionDir::INPUT))?,
        cwd: resolved.contest_directory.clone(),
    };
    resolved.revalidate()?;
    let editor_request = editor_request(request, resolved, kind, session, prepared.source_sha256);
    directory.root.publish(REQUEST, &editor_request)?;
    store
        .requests
        .publish(&format!("{session}.json"), &editor_request)?;
    Ok(launch)
}

fn editor_request(
    request: &StartRequest,
    resolved: &Resolved,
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
        contest_directory: resolved.contest_directory.clone(),
        source: resolved.source.clone(),
        source_sha256,
    }
}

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
/// Nothing incomplete and nothing unlocked ever has the name of a session.
fn create(store: &Store) -> io::Result<NewSession> {
    let session = SessionId::random()?;
    let created = (|| {
        let directory = SessionDir::create(&store.partial, &session)?;
        let locks = Locks {
            owner: Some(FileLock::create(&directory.owner_lock())?),
            _files: FileLock::create(&directory.root.file(SessionDir::FILES_LOCK))?,
        };
        directory
            .root
            .publish(SESSION, &session_record(&session)?)?;
        drop(directory);
        store
            .partial
            .move_child(session.as_str(), &store.sessions)?;
        Ok((SessionDir::open(&store.sessions, &session)?, locks))
    })();
    match created {
        Ok((directory, locks)) => Ok((session, directory, locks)),
        Err(error) => {
            let _ = store.discard(session.as_str());
            Err(error)
        }
    }
}

fn session_record(session: &SessionId) -> io::Result<SessionRecord> {
    Ok(SessionRecord {
        protocol: PROTOCOL,
        session: session.clone(),
        boot: platform::boot_session()?,
    })
}

/// Removes a session that is over. Waits for other processes, but not without a limit. Until
/// this process may remove the files, `locks` keeps the others from doing it.
fn remove_session(store: &Store, session: &SessionId, locks: Locks) -> Result<(), DebuggerError> {
    let _store_lock = lock_store(store, &|| false)?;
    drop(locks);
    Ok(discard(store, session)?)
}

/// Makes later sessions find `session` as one that is not confirmed to have ended, although
/// its files do not show that any more, or do not exist.
fn remember_lost_records(
    store: &Store,
    session: &SessionId,
    detail: String,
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
        root.publish(SESSION, &session_record(session)?)?;
    }
    root.publish(LOST, &Lost { detail })?;
    drop(root);
    if !is_there {
        store.partial.move_child(name, &store.sessions)?;
    }
    Ok(())
}

/// The caller holds the store lock.
fn discard(store: &Store, session: &SessionId) -> io::Result<()> {
    store.requests.remove_file(&format!("{session}.json"))?;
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
                     A new one can start as soon as nothing of it runs. {HOW_TO_RECOVER} They \
                     are in {}",
                    path.display()
                ),
                may_pass: true,
            },
            Earlier::Unconfirmed {
                detail,
                may_pass,
                after_restart,
            } => Obstacle {
                reason: format!(
                    "an earlier debug session is not confirmed to have ended, so its program may \
                     still run: {detail}\n{}",
                    match after_restart {
                        AfterRestart::Removed =>
                            format!("{HOW_TO_RECOVER} They are in {}", path.display()),
                        AfterRestart::Kept => format!(
                            "Restart macOS, so that nothing of it can run. Its files are not \
                             removed by this version of atc; after the restart, remove them \
                             yourself: {}",
                            path.display()
                        ),
                    }
                ),
                may_pass,
            },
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
                        "warning: {zombies} ended process(es) of an earlier debug session stay in \
                         the process table until macOS restarts; nothing of it runs"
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
        // Waiting for one of them is in vain if another one will not pass.
        if survey
            .obstacle
            .as_ref()
            .is_none_or(|known| known.may_pass && !obstacle.may_pass)
        {
            survey.obstacle = Some(obstacle);
        }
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

/// What an existing session is. Only one that is [`Earlier::Over`] may be removed, and only
/// that one and [`Earlier::Building`] are known to have no running program.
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
#[derive(Debug, PartialEq, Eq)]
enum AfterRestart {
    /// The next sweep recognizes a session of the earlier system and removes it.
    Removed,
    /// Nothing in it can be read that tells when it was made, for example because another
    /// version of atc made it.
    Kept,
}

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
        Some(AdapterResult { left, .. }) if left.reclaimed => {
            return Standing::Gone {
                zombies: left.zombies.len(),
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
#[derive(Debug)]
struct Launch {
    adapter: adapter::AdapterKind,
    input: FileReference,
    cwd: std::path::PathBuf,
}

enum Command {
    End { force: bool },
}

#[derive(Debug, Default)]
struct Outputs(Mutex<BTreeMap<u32, Arc<GenerationOutput>>>);

impl Outputs {
    fn add(&self, generation: ExecutionGeneration) -> Arc<GenerationOutput> {
        let output = Arc::new(GenerationOutput::new());
        let mut outputs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        outputs.insert(generation.0, Arc::clone(&output));
        while outputs.len() > RETAINED_GENERATIONS {
            outputs.pop_first();
        }
        output
    }

    fn get(&self, generation: ExecutionGeneration) -> Option<Arc<GenerationOutput>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&generation.0)
            .cloned()
    }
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
    sinks: Option<(ExecutionGeneration, Sinks)>,
    notices: NoticeReader,
    claimed: bool,
    replies_seen: Vec<String>,
    adapters: Vec<KnownAdapter>,
    /// The last generation request that was read.
    requested: u32,
    /// The records in `gen/` that tell which programs were started: those that this owner
    /// acted on.
    launches: Vec<String>,
}

struct KnownAdapter {
    id: AdapterInstanceId,
    nonce: Nonce,
    finished: bool,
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
        let _ = event_tx.send(Event::Published);
        let owner = Self {
            store,
            id,
            directory,
            locks,
            launch,
            state: Session::new(limits, Instant::now()),
            commands: command_rx,
            events: event_tx,
            outputs: Arc::clone(&outputs),
            sinks: None,
            notices: NoticeReader::new(),
            claimed: false,
            replies_seen: Vec::new(),
            adapters: Vec::new(),
            requested: 0,
            launches: Vec::new(),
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
                inputs.push_back(Input::Failed(format!(
                    "the files of the debug session cannot be used: {error}"
                )));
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
        let directory = &self.directory;
        if !self.claimed {
            if let Some(claim) = directory.root.read::<Claim>(CLAIM)?
                && claim.session == self.id
            {
                self.claimed = true;
                self.store
                    .requests
                    .remove_file(&format!("{}.json", self.id))?;
                inputs.push_back(Input::Claimed);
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
        }
        // What the editor says is read first and handled after its causes: it reports a
        // failure of the adapter, the hook, or the guard only after that happened.
        let notices = self.notices.read(directory)?;
        let finished = self.collect_adapters(inputs)?;
        self.collect_launch(inputs)?;
        // A host that disappeared takes the program with it. What the editor then says about the
        // program is not how that ended by itself.
        let (lost, finished) = finished.into_iter().partition::<Vec<_>, _>(|input| {
            matches!(input, Input::AdapterFinished { end: None, .. })
        });
        inputs.extend(lost);
        // But a Restart is announced before the hook runs again.
        inputs.extend(notices.into_iter().map(|notice| match notice {
            EditorNotice::Exited {
                restarts,
                exit_code,
            } if adapter::lost_its_program(self.launch.adapter, exit_code) => {
                Input::ProgramLost { restarts }
            }
            notice => Input::Notice(notice),
        }));

        let number = self.requested.saturating_add(1);
        let request = self
            .directory
            .generations
            .read::<GenerationRequest>(&bridge::numbered(number, "request"))?;
        if let Some(request) = request {
            self.requested = number;
            if request.session == self.id && request.generation == ExecutionGeneration(number) {
                inputs.push_back(Input::GenerationRequested(request));
            }
        }
        // Nothing follows the end of a host. It was looked at before the files of the hook, so
        // none of them is missed.
        inputs.extend(finished);
        Ok(())
    }

    /// Reports new adapters and returns what to report about ended ones.
    fn collect_adapters(&mut self, inputs: &mut VecDeque<Input>) -> io::Result<Vec<Input>> {
        let files = &self.directory.adapters;
        let next = AdapterInstanceId(self.adapters.len() as u32 + 1);
        if let Some(started) = files.read::<AdapterStarted>(&bridge::numbered(next.0, "started"))?
            && started.adapter == next
        {
            self.adapters.push(KnownAdapter {
                id: next,
                nonce: started.nonce.clone(),
                finished: false,
            });
            inputs.push_back(Input::AdapterStarted {
                adapter: next,
                nonce: started.nonce,
            });
        }
        let mut finished = Vec::new();
        for adapter in self.adapters.iter_mut().filter(|adapter| !adapter.finished) {
            if !is_locked(&files.file(&bridge::adapter_lock(adapter.id)))? {
                adapter.finished = true;
                let result = files
                    .read::<AdapterResult>(&bridge::numbered(adapter.id.0, "result"))
                    .unwrap_or_default();
                finished.push(Input::AdapterFinished {
                    adapter: adapter.id,
                    end: result
                        .filter(|result| result.nonce == adapter.nonce)
                        .map(|result| result.end),
                });
            }
        }
        Ok(finished)
    }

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
                    let message = format!("the output streams could not be prepared: {error}");
                    let _ = self.answer(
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
            Action::Refuse { request, message } => {
                self.answer(&request, ReadyAnswer::Refused { message })
                    .map_err(failed)?;
            }
            Action::Expire(generation) => {
                if let Some((_, sinks)) = self.sinks.take_if(|(current, _)| *current == generation)
                {
                    sinks.finish();
                }
            }
            Action::Proceed { generation, nonce } => {
                // Both streams are connected, so nobody needs the names any more.
                if let Some((_, sinks)) = &self.sinks {
                    sinks.unlink();
                }
                self.remember_launch(generation, ["launched", "guard"]);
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

    fn prepare(&mut self, request: &GenerationRequest) -> io::Result<()> {
        let output = self.outputs.add(request.generation);
        let sinks = Sinks::create(&self.directory.io, request.generation, &output)?;
        let answer = ReadyAnswer::Launch {
            stdin: self.launch.input.clone(),
            stdout: sinks.reference(Stream::Stdout),
            stderr: sinks.reference(Stream::Stderr),
            cwd: self.launch.cwd.clone(),
        };
        self.answer(request, answer)?;
        self.remember_launch(request.generation, ["request", "ready"]);
        self.sinks = Some((request.generation, sinks));
        Ok(())
    }

    fn answer(&self, request: &GenerationRequest, answer: ReadyAnswer) -> io::Result<()> {
        self.directory.generations.publish(
            &bridge::numbered(request.generation.0, "ready"),
            &Ready {
                session: self.id.clone(),
                adapter: request.adapter,
                generation: request.generation,
                nonce: request.nonce.clone(),
                answer,
            },
        )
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

    fn remember_launch(&mut self, generation: ExecutionGeneration, kinds: [&str; 2]) {
        self.launches
            .extend(kinds.map(|kind| bridge::numbered(generation.0, kind)));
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

    fn finish(mut self, reason: EndReason) {
        // The session already asked for both; a host must never find a live owner here.
        self.sinks = None;
        self.locks.owner = None;
        let standing = standing(&self.directory, LATE_HOST_LIMIT, RECHECK_LIMIT);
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
                let remembered = remember_lost_records(&store, &id, detail.clone());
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

fn claimable(store: &Store, session: &SessionId) -> Result<(), String> {
    let unreadable = |error: io::Error| format!("the session cannot be read: {error}");
    let directory = SessionDir::open(&store.sessions, session).map_err(unreadable)?;
    let request = bridge::checked_request(&directory).map_err(|refusal| refusal.0)?;
    if !is_locked(&directory.owner_lock()).map_err(unreadable)? {
        return Err("the atc process that made the request has ended".into());
    }
    prepare::check_unchanged(&request.source, &request.source_sha256)
}

/// Runs a debug adapter for an editor window. Standard input and output carry the debug
/// protocol of the adapter.
pub(crate) fn adapter_host(session: &SessionId, instance: &EditorInstanceId) -> io::Result<u8> {
    host::run(session, instance)
}

/// Joins and guards the process group of a program. Does not return on success.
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

#[cfg(test)]
#[path = "owner_tests.rs"]
mod tests;
