//! The owner of a session on Windows: the parts that differ from macOS (DBG1_WC3_DESIGN.md 20.9).
//!
//! **What proves that processes are gone.** While the owner runs, only the proofs of its own ledger
//! (C-1, N-1): a job of an adapter is made here, watched before anything may run in it, entered as
//! permitted before the permission is published (C-3), and ended with [`end_generation`] once its
//! host no longer holds its lock, which is what keeps that host from starting anything (S-5). What a
//! host recorded tells how its adapter ended, never what is left. A later atc judges an earlier
//! session with [`examine`] alone, under the store lock (C-4, C-5).
//!
//! **A Restart** is a new adapter, and a new job. The next generation is permitted only once
//! [`replace`] took the end of the one before: its output finished, its job proved to be empty by
//! the owner's ledger within the one deadline of the replacement, and nothing that has not been
//! verified (C-2, N-2, S-9). The proof goes on with the permission and stays for the record of the
//! session (C-9); the job and its members are let go of at once (S-7). Whatever fails ends the
//! session, and the job is ended again with the session.
//!
//! **The end of a session.** The owner releases its own lock first, so that no host starts anything
//! more and none registers (N-3), takes back every permission it can still give, ends every job that
//! is not proved yet within one deadline of [`END_LIMIT`], and publishes `reclaimed.json` only once
//! every job that it permitted is proved to be empty, by this run or by a replacement. Only then
//! does it remove the session, with the stop that the record gives (C-3, O-3). Otherwise everything
//! stays, and later sessions are refused until a later atc can tell more.
//!
//! **Resources (S-7).** A job is made only for the current adapter, and only once the end of every
//! job before it was proved and let go of, so the owner holds at most one job whose end is not
//! proved, with at most `ledger::MEMBER_LIMIT` members. The readers of a generation are finished
//! when it expires; one that did not stop keeps its own thread and pipe until the system is done
//! with it, and it keeps any next generation from starting.
//!
//! Only accounts with the ordinary rights of a user take part (S-9): an elevated configuration is
//! refused when a session is started, when the editor checks it, and when a start is permitted, not
//! only once its end cannot be proved.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

use super::{
    EARLIER_POLL, Input, KnownAdapter, LATE_HOST_LIMIT, Locks, NewSession, Obstacle, Owner, POLL,
    Survey, WAITING_FOR_EARLIER, lock_session, lock_store, remember_lost_records,
};
use crate::debugger::adapter::{self, AdapterKind};
use crate::debugger::bridge::{
    self, CLAIM, Claim, EditorRegistration, Failed, GenerationRequest, Grant, Launched, PROTOCOL,
    ReadyAnswer, SESSION, SessionRecord, numbered,
};
use crate::debugger::platform::host::{self, HostStarted, SessionAccount, Skip};
use crate::debugger::platform::tool_path;
use crate::debugger::platform::values_pipe::{Names, ValuesPipes};
use crate::debugger::platform::{
    Account, Binding, Deadline, EDITOR_LIMIT, END_LIMIT, Earlier, EditorProcess, EditorState,
    EndOfJob, FINISH_LIMIT, FileLock, Grants, Job, Ledger, Output, Process, Proof,
    REPLACEMENT_LIMIT, Reclaimed, Recovery, SameAccount, Sinks, Support, Watched, boot_session,
    end_generation, examine, is_locked, remove_earlier, remove_owned, replace,
};
use crate::debugger::prepare::PROGRAM;
use crate::debugger::session::{End, Settled};
use crate::debugger::store::{SessionDir, Store};
use crate::debugger::types::{
    AdapterInstanceId, Completion, DebuggerError, EditorInstanceId, EditorStart, Event,
    ExecutionGeneration, Nonce, Reclaim, RequestNumber, SessionId, Stream,
};

// ---------------------------------------------------------------------------------------------
// Before a session.

/// The longest path below `sessions/` that a tool gets: the name of a session, one of its
/// directories, and a file name with room for those that the compiler gives its temporary files.
fn deepest() -> String {
    format!(r"{}\adapters\{}", "0".repeat(32), "x".repeat(32))
}

/// Whether the tools can use the paths of a session of `store` (DBG1_WINDOWS_SPEC.md 7.2), checked
/// before a session is made. The state directory is the same for every contest, so a path that does
/// not fit keeps this account from debugging until it changes.
pub(super) fn check_store_for_tools(store: &Store) -> Result<(), DebuggerError> {
    let refused = |unfit: tool_path::Unfit| {
        DebuggerError::Unsupported(format!(
            "the debugger cannot be used in this Windows account: its state directory {} cannot \
             be given to GDB and the compiler, since {unfit}. Every other atc command works.",
            tool_path::shown(store.sessions.path())
        ))
    };
    let sessions = tool_path::of_existing(store.sessions.path())?.map_err(refused)?;
    tool_path::with_name(&sessions, &deepest()).map_err(refused)?;
    Ok(())
}

/// The state directory of `store` in the form for tools, for the editor extension. One that the
/// tools cannot use is refused for the same reason as at the start of a session.
pub(super) fn state_directory(store: &Store) -> Result<std::path::PathBuf, String> {
    check_store_for_tools(store).map_err(|error| error.to_string())?;
    match tool_path::of_existing(store.root.path()) {
        Ok(Ok(directory)) => Ok(directory),
        Ok(Err(unfit)) => Err(format!(
            "the debugger state {} cannot be used, since {unfit}",
            tool_path::shown(store.root.path())
        )),
        Err(error) => Err(format!(
            "the debugger state {} cannot be read: {error}",
            tool_path::shown(store.root.path())
        )),
    }
}

/// The account of this atc, if the debugger runs with it (S-9). Read once, before anything is made.
pub(super) fn supported_account() -> Result<Account, DebuggerError> {
    supported(Account::current())
}

/// `account`, if the debugger runs with it.
fn supported(account: io::Result<Account>) -> Result<Account, DebuggerError> {
    let account = account.map_err(|error| {
        DebuggerError::Unsupported(format!("the rights of atc cannot be read: {error}"))
    })?;
    match account.support() {
        Ok(Support::Standard) => Ok(account),
        Ok(Support::Elevated) => Err(DebuggerError::Unsupported(ELEVATED.into())),
        Err(reason) => Err(DebuggerError::Unsupported(format!(
            "the debugger does not run {reason}"
        ))),
    }
}

/// Why an elevated configuration is refused.
const ELEVATED: &str = "the debugger does not run as administrator yet: start atc and VS Code \
                        without administrator rights";

/// Cleans up, makes sure that no earlier session of this state directory can still have a running
/// process, and creates a new one with `account`. Waits at most for `limit` for an earlier session
/// that may be about to end, looking at it again under the store lock each time.
pub(super) fn begin(
    store: &Store,
    account: &Account,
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
            let created = create(store, account)?;
            drop(store_lock);
            return Ok(created);
        };
        drop(store_lock);
        if !obstacle.may_pass || Instant::now() >= deadline {
            return Err(DebuggerError::Busy(obstacle.reason));
        }
        if !std::mem::replace(&mut told, true) {
            notify(WAITING_FOR_EARLIER);
        }
        std::thread::sleep(EARLIER_POLL);
    }
}

/// Removes the sessions that [`examine`] finds stopped, and nothing else (C-4). The caller holds the
/// store lock. A session that is not confirmed to have ended stays as it is, and nothing tells the
/// user to remove it or to restart Windows: atc would not remove it after a restart either, until
/// that has been tried (`REMOVES_AFTER_RESTART`, C-8).
fn sweep(store: &Store) -> io::Result<Survey> {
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
        let obstacle = match examine(store, &session) {
            Earlier::Owned => Obstacle {
                reason: "another debug session is running; end it before starting a new one".into(),
                may_pass: false,
            },
            Earlier::Working(detail) => Obstacle {
                reason: format!(
                    "an earlier debug session has not ended yet: {detail}\n\
                     A new one can start as soon as nothing of it runs. Its files are in {}",
                    path.display()
                ),
                may_pass: true,
            },
            Earlier::Stopped(stop) => {
                if let Err(error) = remove_earlier(store, stop) {
                    survey
                        .notes
                        .push(format!("files of an earlier session are left: {error}"));
                }
                continue;
            }
            Earlier::Unconfirmed { detail, recovery } => Obstacle {
                reason: format!(
                    "an earlier debug session is not confirmed to have ended, so its program may \
                     still run: {detail}\n{}",
                    match recovery {
                        Recovery::Restart | Recovery::Resolve => format!(
                            "Its files are kept in {}, and no new debug session starts while \
                             that is so.",
                            path.display()
                        ),
                        Recovery::Kept => format!(
                            "This version of atc leaves its files in {} as they are.",
                            path.display()
                        ),
                    }
                ),
                may_pass: false,
            },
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

/// Creates the directory of a new session with the record of `account`, and locks it. The caller
/// holds the store lock. A session that could not be locked is left for the next sweep, which finds
/// that nothing was permitted in it: Windows removes a session only once that is known.
fn create(store: &Store, account: &Account) -> io::Result<NewSession> {
    let session = SessionId::random()?;
    let record = SessionAccount {
        record: SessionRecord {
            protocol: PROTOCOL,
            session: session.clone(),
            boot: boot_session()?,
        },
        account: account.clone(),
    };
    store.publish_session(&session, SESSION, &record)?;
    let (directory, locks) = lock_session(store, &session)?;
    Ok((session, directory, locks))
}

/// Removes a session whose owner never ran, so that nothing was permitted in it: its record says
/// so, and the removal takes that record like every other one.
pub(super) fn remove_unused(
    store: &Store,
    directory: SessionDir,
    locks: Locks,
) -> Result<(), DebuggerError> {
    let record = read_record(&directory)?;
    let closed = Grants::new(&record).close();
    let reclaimed = Reclaimed::new(closed, Vec::new()).map_err(io::Error::other)?;
    let stop = reclaimed.publish(&directory)?;
    remove_owned(store, stop, directory, locks.into_vec(), &|| false)
        .map_err(|unremoved| DebuggerError::from(unremoved.into_error()))
}

fn read_record(directory: &SessionDir) -> io::Result<SessionAccount> {
    directory
        .root
        .read::<SessionAccount>(SESSION)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the session has no record"))
}

impl Locks {
    /// What a removal releases.
    fn into_vec(self) -> Vec<FileLock> {
        self.owner.into_iter().chain([self._files]).collect()
    }
}

/// The input and the program of a session, held open for its whole life with sharing for reading
/// only: nobody can write, replace, rename, or remove them meanwhile, and the debugger and the
/// program can still read them (DBG1_WINDOWS_SPEC.md 5.2, item 7). This is what the device and inode
/// of a [`bridge::FileReference`] are on macOS. They are closed before the session is removed.
#[derive(Debug)]
pub(super) struct HeldFiles {
    _input: File,
    _program: File,
}

impl HeldFiles {
    pub(super) fn open(directory: &SessionDir) -> io::Result<Self> {
        Ok(Self {
            _input: hold(&directory.root.file(SessionDir::INPUT))?,
            _program: hold(&directory.program.file(PROGRAM))?,
        })
    }
}

/// Opens a regular file, never what a link in its place names.
fn hold(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a regular file: {}", path.display()),
        ));
    }
    Ok(file)
}

// ---------------------------------------------------------------------------------------------
// The editor side.

/// Whether the account that runs `atc debugger check`, which is the editor's, may take part in the
/// session of `directory` (S-9). `current` is what it read for itself.
pub(super) fn check_account(
    directory: &SessionDir,
    current: io::Result<Account>,
) -> Result<(), String> {
    let record =
        read_record(directory).map_err(|error| format!("the session cannot be read: {error}"))?;
    match Account::check(&record.account, current.as_ref()) {
        Ok(Support::Standard) => Ok(()),
        Ok(Support::Elevated) => Err(ELEVATED.into()),
        Err(refusal) => Err(refusal.to_string()),
    }
}

/// GDB, which the owner found and recorded for the session (`adapter::gdb`), with the launch hook.
/// The host writes the hook into the session and holds it open, so that nobody changes it, until
/// GDB has ended. Every path that GDB gets is in the form for tools.
pub(super) struct Gdb;

impl host::Adapter for Gdb {
    fn program(&self, granted: &host::Granted<'_>) -> io::Result<host::Program> {
        let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
        if granted.request.adapter != AdapterKind::Gdb.name() {
            return Err(invalid(format!(
                "the session is for the debug adapter {:?}, and on Windows the host runs GDB",
                granted.request.adapter
            )));
        }
        let directory = granted.directory;
        let record = directory
            .root
            .read::<adapter::GdbRecord>(adapter::GDB_RECORD)?
            .ok_or_else(|| invalid("the session records no GDB".into()))?;
        let (program, unchanging) = adapter::recorded_gdb(&record)?;
        let unfit = |what: &str, unfit: tool_path::Unfit| {
            invalid(format!("{what} cannot be given to GDB: {unfit}"))
        };
        let session = tool_path::of_existing(directory.root.path())?
            .map_err(|reason| unfit("the session directory", reason))?;
        let number = granted.binding.adapter;
        let name = format!("{number}.hook.py");
        directory
            .adapters
            .create_file(&name, adapter::gdb_launch_hook().as_bytes())?;
        let file = directory.adapters.file(&name);
        let held = hold(&file)?;
        let hook =
            tool_path::of_existing(&file)?.map_err(|reason| unfit("the launch hook", reason))?;
        let bin = program
            .parent()
            .ok_or_else(|| invalid("GDB has no directory".into()))?
            .to_path_buf();
        let mut environment = vec![("PATH".into(), adapter::gdb_path_with(&bin)?)];
        environment.extend(adapter::gdb_hook_environment(
            &granted.binding.session,
            &session,
            number,
            granted.binding.generation,
            granted.nonce,
        ));
        Ok(host::Program {
            path: program,
            arguments: adapter::gdb_arguments(&hook),
            directory: bin,
            environment,
            held: vec![held],
            kept_until_created: vec![unchanging],
        })
    }
}

/// Runs the host of an adapter for an editor window (`host::serve`).
pub(super) fn adapter_host(
    session: &SessionId,
    instance: &EditorInstanceId,
    start: EditorStart,
) -> io::Result<u8> {
    host::serve(host::Host {
        store: Store::open()?,
        session,
        instance,
        start,
        account: Account::current(),
        adapter: &Gdb,
        limits: host::Limits::default(),
        reached: &|_| {},
    })
}

// ---------------------------------------------------------------------------------------------
// The owner.

/// What the owner of a session holds on Windows.
pub(super) struct State {
    record: SessionAccount,
    ledger: Ledger,
    /// `None` once nothing is permitted any more.
    grants: Option<Grants>,
    /// Every start that was permitted, in order.
    permitted: Vec<Permitted>,
    /// The proofs of the jobs whose end is proved, one for each, for `reclaimed.json`.
    proofs: Vec<Proof>,
    /// The editor that claimed the session, held from the claim on.
    editor: Option<EditorProcess>,
    /// The number of the host whose record is read next.
    next: AdapterInstanceId,
}

/// A start that was permitted, in the job of one adapter.
struct Permitted {
    binding: Binding,
    /// Of the request for the generation.
    nonce: Nonce,
    /// `None` once its end is proved: the ledger lets go of the job and its members then.
    watched: Option<Watched>,
    output: Output,
    /// Until the run expires. `None` also if they could not be made.
    values: Option<ValuesPipes>,
    replacement: Replacement,
    /// The first record of the program that was looked at, and whether that program is in the job.
    program: Option<(Launched, Result<(), String>)>,
    /// When the session first knew that the editor ends this adapter (Stop or Restart), and
    /// whether its program was ended since (`end_programs_left_running`).
    dismissed: Option<(Instant, bool)>,
}

/// How long an adapter that the editor ends may take to end its program before the owner does
/// (F-3 of DBG1-WF). GDB 17.2 can leave a request that VS Code sends right after the start (`threads`)
/// waiting until the program stops, and every later one behind it, also the `terminate` of a Stop or
/// a Restart: GDB answers once the program has ended.
const DISMISSED_PROGRAM_LIMIT: Duration = Duration::from_secs(2);

/// The exit code of everything that atc ends: a member of a job (`Job::end_member`), a whole job
/// (`Job::end`, also by the host of the adapter), and a program that was never resumed
/// (`spawn::Suspended`).
const ENDED_BY_ATC: u32 = 1;

/// How far the end of a job is, before the next generation.
#[derive(Debug, Clone, Copy)]
enum Replacement {
    NotBegun,
    /// The one deadline that it has, from when the next adapter replaced this one.
    By(Deadline),
    /// It could not be proved in time. It is ended again with the session.
    Refused,
}

// The session gives the request of a next generation as long as a replacement may take.
const _: () =
    assert!(REPLACEMENT_LIMIT.as_millis() == crate::debugger::session::SETTLE_LIMIT.as_millis());

impl State {
    pub(super) fn new(directory: &SessionDir) -> io::Result<Self> {
        let record = read_record(directory)?;
        Ok(Self {
            grants: Some(Grants::new(&record)),
            record,
            ledger: Ledger::start()?,
            permitted: Vec::new(),
            proofs: Vec::new(),
            editor: None,
            next: AdapterInstanceId(1),
        })
    }

    /// Holds the process of the editor that wrote `claim`, as it registered, unless it started
    /// after the claim. Nothing is held if its registration cannot be read: the editor is not known
    /// then.
    pub(super) fn hold_editor(&mut self, store: &Store, directory: &SessionDir, claim: &Claim) {
        let claimed = std::fs::metadata(directory.root.file(CLAIM))
            .and_then(|metadata| metadata.modified())
            .unwrap_or_else(|_| SystemTime::now());
        let name = format!("{}.json", String::from(claim.instance.clone()));
        self.editor = store
            .editors
            .read::<EditorRegistration>(&name)
            .ok()
            .flatten()
            .filter(|registration| registration.instance == claim.instance)
            .map(|registration| EditorProcess::hold(registration.pid, claimed));
    }

    /// Whether the editor has ended, waiting a moment for it.
    pub(super) fn editor_state(&self) -> EditorState {
        self.editor.as_ref().map_or(EditorState::Unknown, |editor| {
            editor.state_within(EDITOR_LIMIT)
        })
    }

    /// Finds out who opened the pipes of the variables, once they are open. The answer is about
    /// the variables alone: a run is permitted, and ends, without a look at it.
    pub(super) fn look_at_values(&mut self) {
        if let Some(permitted) = self.permitted.last_mut()
            && let (Some(values), Some(watched)) = (&mut permitted.values, &permitted.watched)
        {
            values.check(|client, at| check_client(client, at, "pipe", watched.job()).is_ok());
        }
    }

    /// Finishes the readers of `generation`, which expired. What they gave stays for the end of
    /// its job.
    pub(super) fn expire(&mut self, generation: ExecutionGeneration) {
        let Some(permitted) = self.of_generation_mut(generation) else {
            return;
        };
        // Its threads are told to end, and nothing waits for them.
        permitted.values = None;
        if let Output::Open(_) = permitted.output {
            let Output::Open(sinks) = std::mem::replace(&mut permitted.output, Output::Unknown)
            else {
                unreachable!("matched above");
            };
            permitted.output = Output::Done(sinks.finish_within(FINISH_LIMIT));
        }
    }

    /// The exit code that Windows recorded for the program of the adapter that the editor calls
    /// `start`, if that program certainly ended by itself. Asked when GDB tells that a program ended
    /// with 0: it tells that also of one that died of an exception, and of one that it let go of
    /// (DBG1_WINDOWS_SPEC.md 2.6).
    ///
    /// Nothing is waited for: the system has the code by the time that GDB tells of the end. `None`
    /// if it cannot be told: the program still runs, it cannot be looked at, or atc may have ended
    /// it. The last one is so
    ///
    /// - if the code is [`ENDED_BY_ATC`]. GDB tells the 1 of a program that ends itself with it, so
    ///   beside a 0 of GDB it comes from the end of the job, after GDB let go of the program.
    /// - once the owner let go of the job, whose last handle ends what is left in it.
    ///
    /// An adapter runs one program, so nothing of an earlier or a later run is ever read. While the
    /// job is watched, its ledger holds the program, so that its number is not used again.
    pub(super) fn own_exit_code(
        &self,
        adapters: &[KnownAdapter],
        start: EditorStart,
    ) -> Option<u32> {
        let adapter = adapters.iter().find(|adapter| adapter.start == start)?.id;
        let permitted = (self.permitted.iter())
            .find(|permitted| permitted.binding.adapter == adapter)
            .filter(|permitted| permitted.watched.is_some())?;
        let Some((launched, Ok(()))) = &permitted.program else {
            return None;
        };
        let program = Process::find(launched.process).ok().flatten()?;
        let code = program.recorded_exit_code().ok().flatten()?;
        Some(code).filter(|&code| code != ENDED_BY_ATC)
    }

    fn of_generation_mut(&mut self, generation: ExecutionGeneration) -> Option<&mut Permitted> {
        self.permitted
            .iter_mut()
            .find(|permitted| permitted.binding.generation == generation)
    }
}

impl Permitted {
    /// Whether the program that the hook of the adapter recorded is in the job of the adapter
    /// (DBG1_WINDOWS_SPEC.md 4.4 d): there is no guard on Windows. Looked at once, and the answer is
    /// only about that record (Q-1 of DBG1_WC4_REVIEW_R1.md): a record of another request is never
    /// looked at, and a record that differs from the one that was looked at fails, whatever the
    /// answer was. The hook writes its record once and nothing replaces a published file, so a
    /// different one means that somebody changed the private files of the session.
    fn check_program(&mut self, launched: &Launched) -> Result<(), String> {
        if let Some((seen, checked)) = &self.program {
            return if seen == launched {
                checked.clone()
            } else {
                Err("the record of the program changed after it was looked at".into())
            };
        }
        let checked = self.look_at_program(launched);
        self.program = Some((launched.clone(), checked.clone()));
        checked
    }

    fn look_at_program(&self, launched: &Launched) -> Result<(), String> {
        if launched.nonce != self.nonce {
            return Err("the record of the program belongs to another request".into());
        }
        let pid = launched.process.pid;
        match (&self.watched, Process::find(launched.process)) {
            (None, _) => Err("the job of the debug adapter is gone".into()),
            (Some(watched), Ok(Some(process))) => match watched.job().contains(&process) {
                Ok(true) => Ok(()),
                Ok(false) => Err(format!(
                    "the program (process {pid}) is not in the job of its debug adapter"
                )),
                Err(error) => Err(format!(
                    "whether the program (process {pid}) is in the job of its debug adapter \
                     cannot be told: {error}"
                )),
            },
            (Some(_), Ok(None)) => Err(format!(
                "the program (process {pid}) had ended before it could be looked at"
            )),
            (Some(_), Err(error)) => Err(format!(
                "the program (process {pid}) cannot be looked at: {error}"
            )),
        }
    }
}

/// Whether both streams of a generation were opened by a process of the job of its adapter (15.8.8,
/// L-4 of DBG1_WC2_REVIEW_R1.md): a process that the system names as the one that connected, that had
/// started by the time that the connection was seen, and that is in the job. Not knowing one of these
/// is a failure.
///
/// The time rules out a process that took the number of the writer after its reader saw the
/// connection, unless the clock of the system was set back in between; one that took it between the
/// connection and that moment passes. So this does not prove which process connected, only that the
/// process named is a member of the job that had started by then (DBG1_WC4_REVIEW_R1.md 5).
fn check_clients(sinks: &Sinks, job: &Job) -> Result<(), String> {
    for stream in [Stream::Stdout, Stream::Stderr] {
        let name = match stream {
            Stream::Stdout => "standard output",
            Stream::Stderr => "standard error",
        };
        let Some(at) = sinks.connected_at(stream) else {
            return Err(cannot_be_told(name));
        };
        check_client(sinks.client(stream), at, name, job)?;
    }
    Ok(())
}

fn cannot_be_told(name: &str) -> String {
    format!("the process that opened the {name} of the program cannot be told")
}

/// The check of [`check_clients`] for one pipe, which `client` opened at the latest at `at`.
fn check_client(
    client: Option<&Process>,
    at: SystemTime,
    name: &str,
    job: &Job,
) -> Result<(), String> {
    let client = client.ok_or_else(|| cannot_be_told(name))?;
    let pid = client.id().pid;
    if !client.started_by(at) {
        return Err(format!(
            "process {pid} has the number of the process that opened the {name} of the program, \
             but it started after that"
        ));
    }
    match job.contains(client) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "the {name} of the program was opened by process {pid}, which is not in the job of \
             its debug adapter"
        )),
        Err(error) => Err(format!(
            "whether process {pid}, which opened the {name} of the program, is in the job of its \
             debug adapter cannot be told: {error}"
        )),
    }
}

/// Gives up `next` if its host took the number but did not register, and a later host did (L-4,
/// N-3): only a number with a lock file, and only under its lock. A host that holds it, one that
/// registered meanwhile, and an error leave it as it is. That says nothing about whether the host
/// is gone: one that was only late gives up without starting anything.
fn gave_up(directory: &SessionDir, next: AdapterInstanceId) -> bool {
    let files = &directory.adapters;
    let later = || {
        let names = files.names()?;
        let numbers = bridge::numbers(&names, "started.json");
        io::Result::Ok(numbers.into_iter().any(|number| number > next.0))
    };
    match files.contains(&bridge::adapter_lock(next)) {
        Ok(true) => {}
        _ => return false,
    }
    if !matches!(later(), Ok(true)) {
        return false;
    }
    matches!(host::skip(directory, next), Ok(Skip::Skipped))
}

impl Owner {
    /// Reports the next adapter once its host registered, or once its number was given up.
    pub(super) fn collect_registration(
        &mut self,
        inputs: &mut std::collections::VecDeque<Input>,
    ) -> io::Result<()> {
        let next = self.windows.next;
        if !self.state.expects_adapter() || next.0 > host::NUMBERS {
            return Ok(());
        }
        let started = self
            .directory
            .adapters
            .read::<HostStarted>(&numbered(next.0, "started"))?;
        match started {
            Some(HostStarted { started, account }) if started.adapter == next => {
                self.windows.next = AdapterInstanceId(next.0 + 1);
                self.adapters.push(KnownAdapter {
                    id: next,
                    nonce: started.nonce.clone(),
                    start: started.start,
                    finished: false,
                    account,
                });
                inputs.push_back(Input::AdapterStarted {
                    adapter: next,
                    nonce: started.nonce,
                    start: started.start,
                });
            }
            Some(_) => {}
            None if gave_up(&self.directory, next) => {
                self.windows.next = AdapterInstanceId(next.0 + 1);
                inputs.push_back(Input::Skipped { adapter: next });
            }
            None => {}
        }
        Ok(())
    }

    /// Ends the jobs of the adapters that others replaced, once their hosts let go of them or the
    /// deadline of the replacement has passed, and tells the session whether the next generation
    /// may start (C-2, C-9). The deadline is the one that the session gives the request of the next
    /// generation (`Limits::settle`, [`REPLACEMENT_LIMIT`]), counted from when that request was
    /// read: it is taken once, when the request waits, and kept. Before a request waits, nothing is
    /// ended. An adapter that was never permitted a start has no job, so nothing of it can run.
    pub(super) fn collect_settling(&mut self, inputs: &mut std::collections::VecDeque<Input>) {
        for &adapter in self.state.settling() {
            let permitted = self
                .windows
                .permitted
                .iter_mut()
                .find(|permitted| permitted.binding.adapter == adapter);
            let Some(permitted) = permitted else {
                inputs.push_back(Input::Settled {
                    adapter,
                    found: Settled::Gone,
                });
                continue;
            };
            let deadline = match permitted.replacement {
                Replacement::Refused => continue,
                Replacement::By(deadline) => deadline,
                Replacement::NotBegun => {
                    let Some(until) = self.state.settle_by() else {
                        continue;
                    };
                    let deadline = Deadline::at_moment(until);
                    permitted.replacement = Replacement::By(deadline);
                    deadline
                }
            };
            let Some(watched) = &permitted.watched else {
                inputs.push_back(Input::Settled {
                    adapter,
                    found: Settled::Gone,
                });
                continue;
            };
            let lock = self.directory.adapters.file(&bridge::adapter_lock(adapter));
            if matches!(is_locked(&lock), Ok(true)) && !deadline.has_passed() {
                continue;
            }
            let output = std::mem::replace(&mut permitted.output, Output::Unknown);
            let ended = end_generation(output, watched, &lock, deadline);
            let found = match replace(ended, &permitted.binding) {
                Ok(replaced) => {
                    self.windows.proofs.push(replaced.into_proof());
                    permitted.watched = None;
                    Settled::Gone
                }
                Err(reason) => {
                    permitted.replacement = Replacement::Refused;
                    Settled::Never(reason)
                }
            };
            inputs.push_back(Input::Settled { adapter, found });
        }
    }

    /// Ends the program of an adapter that the editor ends (Stop or Restart) but that has not ended
    /// after [`DISMISSED_PROGRAM_LIMIT`]: the program that its hook recorded and that was found in
    /// its job, by number and start time, once, and nothing else of the job (F-3 of DBG1-WF). GDB is
    /// left to end as the editor asked; the end of the job is proved as for any end.
    pub(super) fn end_programs_left_running(&mut self) {
        let now = Instant::now();
        for permitted in &mut self.windows.permitted {
            let adapter = permitted.binding.adapter;
            if !self.state.is_dismissed(adapter) {
                continue;
            }
            let (since, ended) = permitted.dismissed.get_or_insert((now, false));
            if *ended || now.duration_since(*since) < DISMISSED_PROGRAM_LIMIT {
                continue;
            }
            *ended = true;
            let lock = self.directory.adapters.file(&bridge::adapter_lock(adapter));
            if let (Some(watched), Some((launched, Ok(()))), Ok(true)) =
                (&permitted.watched, &permitted.program, is_locked(&lock))
            {
                let _ = watched.job().end_member(launched.process);
            }
        }
    }

    /// What the hook of the current generation recorded, and whether its streams are connected.
    /// There is no guard: the program is let run only once the owner found it, and the processes
    /// that opened its streams, in the job of its adapter (15.8.8).
    pub(super) fn collect_launch(
        &mut self,
        inputs: &mut std::collections::VecDeque<Input>,
    ) -> io::Result<()> {
        let files = &self.directory.generations;
        if let Some((generation, starting)) = self.state.launching() {
            let name = |kind| numbered(generation.0, kind);
            if starting && let Some(launched) = files.read::<Launched>(&name("launched"))? {
                inputs.push_back(Input::Launched {
                    generation,
                    nonce: launched.nonce.clone(),
                    pid: launched.process.pid,
                });
                let checked = match self.windows.of_generation_mut(generation) {
                    Some(permitted) => permitted.check_program(&launched),
                    None => Err("no job was made for the program".into()),
                };
                inputs.push_back(match checked {
                    Ok(()) => Input::Guarded {
                        generation,
                        nonce: launched.nonce,
                    },
                    Err(message) => Input::LaunchFailed {
                        generation,
                        nonce: launched.nonce,
                        message,
                    },
                });
            }
            if let Some(failed) = files.read::<Failed>(&name("failed"))? {
                inputs.push_back(Input::LaunchFailed {
                    generation,
                    nonce: failed.nonce,
                    message: failed.message,
                });
            }
        }
        // Only once the program was recorded: before that, nothing waits for the streams.
        if let Some(generation) = self.state.connecting()
            && let Some(permitted) = self.windows.of_generation_mut(generation)
            && let (Output::Open(sinks), Some(watched)) = (&permitted.output, &permitted.watched)
            && sinks.connected()
        {
            inputs.push_back(match check_clients(sinks, watched.job()) {
                Ok(()) => Input::StreamsConnected { generation },
                Err(message) => Input::LaunchFailed {
                    generation,
                    nonce: permitted.nonce.clone(),
                    message,
                },
            });
        }
        Ok(())
    }

    /// Makes the job of the adapter that asked, watches it, enters the start as permitted, and only
    /// then publishes the permission (C-3). A permission that could not be published leaves the job
    /// to be ended with the session.
    pub(super) fn prepare(&mut self, request: &GenerationRequest) -> io::Result<()> {
        let refused = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
        let generation = request.generation;
        let known = self
            .adapters
            .iter()
            .find(|adapter| adapter.id == request.adapter)
            .ok_or_else(|| refused("its debug adapter is not known".into()))?;
        let record = &self.windows.record;
        // What the host recorded of its own account, for this adapter only (S-2, S-9).
        let same = SameAccount::admit(
            &self.id,
            known.id,
            &record.account,
            Ok(known.account.clone()),
        )
        .map_err(|refusal| refused(refusal.to_string()))?;
        if same.support() != Support::Standard {
            return Err(refused(ELEVATED.into()));
        }
        let binding = Binding {
            session: self.id.clone(),
            adapter: known.id,
            nonce: known.nonce.clone(),
            generation,
            boot: record.record.boot.clone(),
        };
        let output = self.outputs.add(generation);
        let sinks = Sinks::create(&self.id, &output)?;
        let job = Job::create(&binding.job())?;
        let watched = self.windows.ledger.watch(job, binding.clone(), same)?;
        // Before the host may start GDB, which opens them once. Without them, the run goes on
        // without variables.
        let values = self.make_values(generation);
        self.windows
            .grants
            .as_mut()
            .ok_or_else(|| refused("the session permits nothing any more".into()))?
            .enter(&binding)?;
        let job = binding.job();
        self.windows.permitted.push(Permitted {
            binding,
            nonce: request.nonce.clone(),
            watched: Some(watched),
            output: Output::Open(sinks),
            values,
            replacement: Replacement::NotBegun,
            program: None,
            dismissed: None,
        });
        let number = RequestNumber(generation.0);
        let grant = Grant::Job { job };
        self.answer(number, request, ReadyAnswer::Launch { grant })?;
        self.remember_launch(generation, &["request", "ready"]);
        Ok(())
    }

    /// The pipes for the variables of `generation`.
    fn make_values(&self, generation: ExecutionGeneration) -> Option<ValuesPipes> {
        let feed = self.values.begin(generation, Instant::now());
        let made = ValuesPipes::create(&Names::new(&self.id, generation), feed);
        if made.is_err() {
            self.values.begin_without(generation, Instant::now());
        }
        made.ok()
    }

    /// Ends the session (C-3): see the module.
    pub(super) fn finish(mut self, end: End) {
        let End { reason, kind } = end;
        // The session already asked for this. Hosts start nothing and register nowhere afterwards,
        // and the locks of the adapters are looked at only from here on (N-3).
        self.locks.owner = None;
        // Nothing waits for a launch here: every job is ended within `END_LIMIT`.
        self.events.send(Event::Reclaiming {
            reason: reason.clone(),
            awaits_launch: false,
        });
        let closed = self.windows.grants.take().map(Grants::close);
        let deadline = Deadline::after(END_LIMIT);
        let mut unproven = Vec::new();
        for permitted in &mut self.windows.permitted {
            permitted.values = None;
            let Some(watched) = permitted.watched.take() else {
                continue;
            };
            let adapter = permitted.binding.adapter;
            let lock = self.directory.adapters.file(&bridge::adapter_lock(adapter));
            let output = std::mem::replace(&mut permitted.output, Output::Unknown);
            let ended = end_generation(output, &watched, &lock, deadline);
            match ended.job {
                EndOfJob::Proved(proof) => self.windows.proofs.push(proof),
                EndOfJob::HostRuns => {
                    unproven.push(format!("the host of adapter {adapter} has not ended"));
                }
                EndOfJob::Unproven { running, unclear } => {
                    let mut reasons = unclear;
                    if !running.is_empty() {
                        let numbers = running.iter().map(|process| process.pid.to_string());
                        reasons.push(format!(
                            "processes still ran: {}",
                            numbers.collect::<Vec<_>>().join(", ")
                        ));
                    }
                    unproven.push(format!(
                        "the end of the processes of adapter {adapter} was not proved: {}",
                        reasons.join("; ")
                    ));
                }
            }
            // Let go of the job and of its members at once (S-7).
            drop(watched);
        }
        // None of the hosts can start anything any more, but one that is still there keeps the
        // session from being moved away.
        wait_for_hosts(&self.directory, deadline.within(LATE_HOST_LIMIT));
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
            launch,
            events,
            windows,
            ..
        } = self;
        // Nothing of the session may be open when it is moved away.
        drop(launch);
        let State { record, proofs, .. } = windows;
        let kept = Some(store.sessions.file(id.as_str()));
        let unconfirmed = |detail: String| Reclaim::Unconfirmed {
            directory: kept.clone(),
            detail,
        };
        let reclaim = match (unproven.is_empty(), lost, closed) {
            (_, Some(lost), _) => {
                let mut details = unproven;
                details.push(lost);
                let detail = details.join("; ");
                drop(directory);
                let remembered =
                    remember_lost_records(&store, &id, detail.clone(), || Ok(record.clone()));
                drop(locks);
                Reclaim::Unconfirmed {
                    directory: kept.clone().filter(|_| remembered.is_ok()),
                    detail,
                }
            }
            (false, None, _) => unconfirmed(unproven.join("; ")),
            (true, None, None) => unconfirmed("the permissions of the session were lost".into()),
            (true, None, Some(closed)) => match Reclaimed::new(closed, proofs) {
                Err(reason) => unconfirmed(reason),
                Ok(reclaimed) => match reclaimed.publish(&directory) {
                    Err(error) => unconfirmed(format!(
                        "the end of every process was proved, but that could not be recorded: \
                         {error}"
                    )),
                    Ok(stop) => {
                        match remove_owned(&store, stop, directory, locks.into_vec(), &|| false) {
                            Ok(()) => Reclaim::Reclaimed,
                            Err(unremoved) => Reclaim::ReclaimedWithWarning {
                                zombies: 0,
                                files: Some(unremoved.to_string()),
                            },
                        }
                    }
                },
            },
        };
        events.send(Event::Completed(Completion {
            reason,
            kind,
            reclaim,
        }));
    }
}

/// Waits until no host holds the lock of a number of the session, but not beyond `limit`.
fn wait_for_hosts(directory: &SessionDir, limit: Duration) {
    let deadline = Instant::now() + limit;
    let Ok(names) = directory.adapters.names() else {
        return;
    };
    for number in bridge::numbers(&names, "lock") {
        let lock = directory
            .adapters
            .file(&bridge::adapter_lock(AdapterInstanceId(number)));
        while matches!(is_locked(&lock), Ok(true)) && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
    }
}

#[cfg(test)]
#[path = "owner_windows_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "owner_windows_gdb_tests.rs"]
mod gdb_tests;
