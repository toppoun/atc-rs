//! The process that the editor starts as the debug adapter, on Windows (DBG1_WC3_DESIGN.md 8).
//!
//! It never reads the debug protocol. It goes through these steps in this order, and nothing may
//! change the order:
//!
//! 1. It checks the request, the claim, the record of the session, and its own account against the
//!    one of the session. If one of them does not fit, it ends without an adapter number.
//! 2. It takes the first adapter number that nobody used, by making the lock file of the number and
//!    locking it. Under that lock, it makes sure that the owner has not given the number up
//!    ([`skip`]), and that the owner still holds the session.
//! 3. It registers (`started`). Then it asks for its generation, and waits for the owner's answer
//!    (`ready`), which permits a start only once the owner has made the job of the adapter.
//! 4. It opens that job by the name that belongs to its own session and number, and holds its
//!    members from then on ([`Tally`]), before anything runs in it. It starts the adapter there,
//!    suspended: the system puts it into the job while it makes it.
//! 5. It records the adapter process, makes sure that the owner still holds the session, and only
//!    then lets it run. Then it lets go of its own standard input and output.
//! 6. It waits until the adapter ends or the owner is gone. Then it starts nothing any more, ends
//!    the job, and proves that every process that was in it has ended, if it can, all within one
//!    deadline.
//! 7. It records how the adapter ended and, as a separate fact, whether that proof was made
//!    (`result`). It closes every handle, and releases its lock last.
//!
//! Once it has registered, it records a result after every failure that it can report, also when
//! nothing ran. It cannot when it is ended, when the result cannot be published, or when it panics;
//! a missing result proves nothing, whatever the reason was. A result says that the processes are
//! gone only with a proof of this host's own ledger about the job of this session, number, and
//! generation, and it says how that proof was made ([`HostProof`]). Its handles are closed before
//! its lock is released, also when it unwinds.
//!
//! What it starts is up to an [`Adapter`]: GDB comes with DBG1-WD. It starts that one program and
//! nothing else, on one thread: while a process is made, the standard streams that it gets are
//! inheritable (see [`Suspended::create`]). It does not judge whether the editor is gone: it is
//! ended together with the editor.

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fmt;
use std::fs::File;
use std::io;
use std::os::windows::fs::MetadataExt as _;
use std::os::windows::io::{AsHandle as _, FromRawHandle as _, IntoRawHandle as _, OwnedHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};

use super::account::{Account, SameAccount, Support};
use super::job::{END_LIMIT, job_name};
use super::ledger::{Binding, Prover, Settlement, Tally};
use super::lock::{FileLock, is_locked};
use super::process::{Process, boot_session};
use super::reclaim::Deadline;
use super::spawn::{Launch, Suspended};
use crate::debugger::bridge::{
    self, AdapterEnd, AdapterProcess, AdapterResult, AdapterStarted, CLAIM, Claim,
    GenerationRequest, Grant, Left, PROTOCOL, Ready, ReadyAnswer, Request, SESSION, SessionRecord,
    StopCause, numbered,
};
use crate::debugger::prepare;
use crate::debugger::store::{SessionDir, Store};
use crate::debugger::types::{
    AdapterInstanceId, EditorInstanceId, EditorStart, ExecutionGeneration, Nonce, SessionId,
};

/// How long the owner may take to answer a request: reading it can take 3 s, and deciding about
/// it 5 s more (DBG1_WINDOWS_SPEC.md 4.4).
pub(in crate::debugger) const READY_LIMIT: Duration = Duration::from_secs(10);

/// How often the host looks at the owner, the adapter, and the job.
const POLL: Duration = Duration::from_millis(50);

/// The most adapter numbers, and requests, of one session.
pub(in crate::debugger) const NUMBERS: u32 = 1000;

/// What the owner writes under the name of an adapter number that it gives up.
const SKIPPED: &str = "skipped";

/// What starts the real debug adapter.
pub(in crate::debugger) trait Adapter {
    /// The program to start once the owner permitted `granted`. It gets the standard streams of the
    /// host, and no other handle. Its working directory must not be in the session directory,
    /// which could not be removed then.
    fn program(&self, granted: &Granted<'_>) -> io::Result<Program>;
}

/// What the owner permitted, for an [`Adapter`] to start.
#[derive(Debug)]
pub(in crate::debugger) struct Granted<'a> {
    pub(in crate::debugger) directory: &'a SessionDir,
    pub(in crate::debugger) request: &'a Request,
    pub(in crate::debugger) binding: &'a Binding,
    /// The nonce of the request for the generation, which records about the program carry.
    pub(in crate::debugger) nonce: &'a Nonce,
}

/// A program to start. Its `Debug` shows the names of the variables, but not their values.
pub(in crate::debugger) struct Program {
    /// An absolute path to an `.exe` file.
    pub(in crate::debugger) path: PathBuf,
    pub(in crate::debugger) arguments: Vec<OsString>,
    pub(in crate::debugger) directory: PathBuf,
    /// Added to the variables of the host, or in place of those with the same name.
    pub(in crate::debugger) environment: Vec<(OsString, OsString)>,
    /// Files that the host keeps open, and so unchanged, until the program has ended: the launch
    /// hook of GDB. The program does not inherit them.
    pub(in crate::debugger) held: Vec<File>,
    /// Files that the host keeps open only until the process of the program was made: GDB itself,
    /// which was compared with what the owner checked. Its image does not change after that, and an
    /// update may replace the file while it runs.
    pub(in crate::debugger) kept_until_created: Vec<File>,
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program")
            .field("path", &self.path)
            .field("arguments", &self.arguments)
            .field("directory", &self.directory)
            .field(
                "environment",
                &self
                    .environment
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .field("held", &self.held.len())
            .field("kept_until_created", &self.kept_until_created.len())
            .finish()
    }
}

/// Where a host is, for whoever watches it in a test. Nothing else depends on these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::debugger) enum Stage {
    /// It holds the lock of its number.
    Numbered,
    /// It published `started`.
    Registered,
    /// It published its request for a generation.
    Requested,
    /// The owner permitted it.
    Granted,
    /// The adapter exists, suspended, in the job.
    Created,
    /// The adapter process is recorded, and it still has not run.
    Recorded,
    /// The adapter runs, and the host has let go of its standard input and output.
    Running,
    /// The host starts nothing any more, and is about to end the job.
    Ending,
    /// The end of the job is settled, proved or not.
    Settled,
    /// The result is published, every handle is closed, and the lock is released.
    Released,
}

/// How long a host waits.
#[derive(Debug, Clone, Copy)]
pub(in crate::debugger) struct Limits {
    /// For the answer of the owner.
    pub(in crate::debugger) ready: Duration,
    /// For the end of the job, all steps together.
    pub(in crate::debugger) end: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ready: READY_LIMIT,
            end: END_LIMIT,
        }
    }
}

/// One host and what it needs.
pub(in crate::debugger) struct Host<'a> {
    pub(in crate::debugger) store: Store,
    pub(in crate::debugger) session: &'a SessionId,
    pub(in crate::debugger) instance: &'a EditorInstanceId,
    pub(in crate::debugger) start: EditorStart,
    /// What this process read of its own account (`Account::current`).
    pub(in crate::debugger) account: io::Result<Account>,
    pub(in crate::debugger) adapter: &'a dyn Adapter,
    pub(in crate::debugger) limits: Limits,
    /// Told whenever a stage is reached.
    pub(in crate::debugger) reached: &'a dyn Fn(Stage),
}

/// `session.json` on Windows: what every system records, and the account of the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct SessionAccount {
    #[serde(flatten)]
    pub(in crate::debugger) record: SessionRecord,
    pub(in crate::debugger) account: Account,
}

/// `adapters/<a>.started.json` of a Windows host: what every system records, and the account that
/// the host runs with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct HostStarted {
    #[serde(flatten)]
    pub(in crate::debugger) started: AdapterStarted,
    pub(in crate::debugger) account: Account,
}

/// `adapters/<a>.result.json` of a Windows host: what every system records, and what a later atc
/// compares with the session before it takes `left.reclaimed` as proof, once the owner is gone
/// (`reclaim`). The nonce of the result is the one of `started`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct HostResult {
    #[serde(flatten)]
    pub(in crate::debugger) result: AdapterResult,
    pub(in crate::debugger) session: SessionId,
    pub(in crate::debugger) adapter: AdapterInstanceId,
    /// The job that the host took, if it did.
    pub(in crate::debugger) job: Option<String>,
    /// The generation that the owner permitted, if it did.
    pub(in crate::debugger) generation: Option<ExecutionGeneration>,
    pub(in crate::debugger) account: Account,
    /// The start of Windows (`boot_session`) during which the host ran.
    pub(in crate::debugger) boot: String,
    /// How the proof behind `left.reclaimed` was made; there is one exactly if that is true.
    pub(in crate::debugger) proof: Option<HostProof>,
}

/// How a host proved that every process of its job has ended (O-3 of DBG1_WC3B2_REVIEW_R1.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct HostProof {
    /// How many processes were in the job.
    pub(in crate::debugger) members: usize,
    /// The way that the host and the session ran. Only `standard` has been verified.
    pub(in crate::debugger) support: Support,
    /// Whether it came by the deadline of the end. Nothing that has a deadline rests on a result
    /// anyway (N-2 of DBG1_WC3B2_REVIEW_R1.md): this is for whoever reads why a session ended late.
    pub(in crate::debugger) in_time: bool,
}

/// `adapters/<a>.skipped.json`: the owner gave number `a` up. No host registers with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct Skipped {
    pub(in crate::debugger) adapter: AdapterInstanceId,
}

/// What became of a number that the owner wanted to give up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::debugger) enum Skip {
    /// It is given up: no host registers with it, now or later.
    Skipped,
    /// Its host registered with it before.
    Registered,
    /// A host holds its lock, and may still register.
    Held,
}

/// Gives up the adapter number `adapter`, whose lock file exists, unless a host registered with it.
/// For the owner of a session, which has to go on with the next number once a host disappeared
/// before it registered (L-4 of DBG1-WB R1, O-2 of DBG1-WC-1; to be used in DBG1-WC-4).
///
/// This decides it under the lock of the number, which the host holds when it looks for this
/// record and when it registers. So either the host registered before, and this says so, or it
/// never registers with the number. How long the owner waited before says nothing about the host;
/// this makes the number a missing one, it does not find out that the host is gone. A host that
/// was only late gives up without starting anything.
pub(in crate::debugger) fn skip(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
) -> io::Result<Skip> {
    let path = directory.adapters.file(&bridge::adapter_lock(adapter));
    let _lock = match FileLock::take(&path) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(Skip::Held),
        Err(error) => return Err(error),
    };
    if directory
        .adapters
        .contains(&numbered(adapter.0, "started"))?
    {
        return Ok(Skip::Registered);
    }
    match directory
        .adapters
        .publish(&numbered(adapter.0, SKIPPED), &Skipped { adapter })
    {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(Skip::Skipped),
    }
}

/// Runs one adapter, and returns the exit code for the host. An error means that the adapter never
/// ran, or that the result could not be recorded.
pub(in crate::debugger) fn serve(host: Host<'_>) -> io::Result<u8> {
    let Host {
        store,
        session,
        instance,
        start,
        account,
        adapter,
        limits,
        reached,
    } = host;
    let directory = SessionDir::open(&store.sessions, session)?;
    let checked = check(&directory, session, instance, account)?;
    let (number, lock) = take_number(&directory)?;
    // From here on, whatever way this returns or unwinds, the handles of the session are closed
    // before the lock is released (DBG1_WINDOWS_SPEC.md 6.3, O-2 of DBG1_WC3B2_REVIEW_R1.md).
    let held = Held {
        directory,
        _store: store,
        _lock: lock,
    };
    let directory = &held.directory;
    reached(Stage::Numbered);
    let (nonce, same) = match register(directory, session, number, start, &checked) {
        Ok(registered) => registered,
        Err(error) => {
            drop(held);
            return Err(error);
        }
    };
    reached(Stage::Registered);

    // From here on the owner learns what happened from the result, also when nothing ran.
    let run = Run {
        directory,
        session,
        request: &checked.request,
        number,
        nonce: &nonce,
        boot: &checked.boot,
        same,
        adapter,
        limits,
        reached,
    };
    let outcome = run.supervise();
    let published = directory.adapters.publish(
        &numbered(number.0, "result"),
        &HostResult {
            result: AdapterResult {
                nonce,
                end: outcome.end.clone(),
                left: outcome.left,
            },
            session: session.clone(),
            adapter: number,
            job: outcome.tally.as_ref().map(|tally| tally.binding().job()),
            generation: outcome.generation,
            account: checked.own,
            boot: checked.boot,
            proof: outcome.proof,
        },
    );
    // Every handle that the session needs is closed before the lock is released (DBG1_WINDOWS_SPEC.md
    // 6.3): the job and its members, and the directories.
    drop(outcome.tally);
    drop(held);
    reached(Stage::Released);
    published?;
    match outcome.end {
        AdapterEnd::NotStarted { message } => Err(io::Error::other(message)),
        _ => Ok(outcome.code),
    }
}

/// What a host holds of its session once it has a number. Its fields are dropped in this order, also
/// when the host unwinds: the lock last.
struct Held {
    directory: SessionDir,
    _store: Store,
    _lock: FileLock,
}

/// What a host found out before it takes a number.
struct Checked {
    request: Request,
    /// The account of the session.
    account: Account,
    /// The account of this process.
    own: Account,
    boot: String,
}

/// Step 1. An error takes nothing: no number, no file.
fn check(
    directory: &SessionDir,
    session: &SessionId,
    instance: &EditorInstanceId,
    account: io::Result<Account>,
) -> io::Result<Checked> {
    let refused = |message: String| io::Error::new(io::ErrorKind::InvalidInput, message);
    let request = bridge::checked_request(directory).map_err(|refusal| refused(refusal.0))?;
    let claimed = directory.root.read::<Claim>(CLAIM)?;
    if claimed.is_none_or(|claim| claim.session != *session || claim.instance != *instance) {
        return Err(refused(
            "this editor window did not claim the session".into(),
        ));
    }
    let record = SessionRecord::read(&directory.root)
        .map_err(|error| refused(format!("the session cannot be used: {error}")))?;
    if record.session != *session {
        return Err(refused("the record belongs to another session".into()));
    }
    let boot = boot_session()?;
    if record.boot != boot {
        return Err(refused(
            "the session was made before Windows was started again".into(),
        ));
    }
    let recorded = directory
        .root
        .read::<SessionAccount>(SESSION)
        .map_err(|error| refused(format!("the session records no account: {error}")))?
        .ok_or_else(|| refused("the session has no record".into()))?;
    Account::check(&recorded.account, account.as_ref())
        .map_err(|refusal| refused(refusal.to_string()))?;
    let own = account?;
    // A process whose working directory is in the session keeps it from being removed.
    let working = std::env::current_dir()?;
    if let Some(problem) = outside_of_session(&working, directory) {
        return Err(refused(format!("the host of the adapter {problem}")));
    }
    Ok(Checked {
        request,
        account: recorded.account,
        own,
        boot,
    })
}

/// Why a process may not work in `working`, if it may not: it is the session directory or in it, or
/// that cannot be told. Both are compared as the system resolves them (`fs::canonicalize`), so that
/// another case of letters, a short name, a junction, or a substituted drive does not make another
/// place of the same one (R-4 of DBG1_WD_REVIEW_R1.md). A path that cannot be resolved is not taken
/// for one outside.
fn outside_of_session(working: &std::path::Path, directory: &SessionDir) -> Option<String> {
    let resolved = std::fs::canonicalize(working).and_then(|working| {
        let session = std::fs::canonicalize(directory.root.path())?;
        Ok(working.starts_with(session))
    });
    match resolved {
        Ok(false) => None,
        Ok(true) => Some("would run in the directory of the session".into()),
        Err(error) => Some(format!(
            "cannot be shown to run outside the directory of the session: {error}"
        )),
    }
}

/// Step 2: takes the first number that no host has used, by creating its lock. The lock of a new
/// file can be busy for a moment, because others look at it; then the number stays unused, and
/// no other one is taken.
fn take_number(directory: &SessionDir) -> io::Result<(AdapterInstanceId, FileLock)> {
    for number in 1..=NUMBERS {
        let adapter = AdapterInstanceId(number);
        match FileLock::create(&directory.adapters.file(&bridge::adapter_lock(adapter))) {
            Ok(lock) => return Ok((adapter, lock)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("the session started too many adapters"))
}

/// Steps 2 and 3, under the lock of the number: whether it may be used, and then `started`.
fn register(
    directory: &SessionDir,
    session: &SessionId,
    adapter: AdapterInstanceId,
    start: EditorStart,
    checked: &Checked,
) -> io::Result<(Nonce, SameAccount)> {
    if directory.adapters.contains(&numbered(adapter.0, SKIPPED))? {
        return Err(io::Error::other(format!(
            "the owner of the session gave up adapter number {adapter}"
        )));
    }
    // The lock exists before the owner is checked. An owner that gives up releases its own lock
    // first and looks for adapter locks afterwards, so one of the two sees the other.
    if !is_locked(&directory.owner_lock())? {
        return Err(io::Error::other("the owner of the session is gone"));
    }
    let same = SameAccount::admit(session, adapter, &checked.account, Ok(checked.own.clone()))
        .map_err(|refusal| io::Error::new(io::ErrorKind::InvalidInput, refusal.to_string()))?;
    let nonce = Nonce::random()?;
    directory.adapters.publish(
        &numbered(adapter.0, "started"),
        &HostStarted {
            started: AdapterStarted {
                protocol: PROTOCOL,
                adapter,
                nonce: nonce.clone(),
                start,
            },
            account: checked.own.clone(),
        },
    )?;
    Ok((nonce, same))
}

/// A registered host.
struct Run<'a> {
    directory: &'a SessionDir,
    session: &'a SessionId,
    request: &'a Request,
    number: AdapterInstanceId,
    /// The nonce of `started`.
    nonce: &'a Nonce,
    boot: &'a str,
    same: SameAccount,
    adapter: &'a dyn Adapter,
    limits: Limits,
    reached: &'a dyn Fn(Stage),
}

/// What a registered host records.
struct Outcome {
    end: AdapterEnd,
    left: Left,
    proof: Option<HostProof>,
    generation: Option<ExecutionGeneration>,
    /// The ledger of the job, if the host took it. It holds the job and its members until the
    /// result is published.
    tally: Option<Tally>,
    code: u8,
}

impl Outcome {
    /// Nothing ran, and the host did not take the job, so it proved nothing either. `why` says why
    /// it did not: it may have opened the job and refused it.
    fn not_started(message: String, generation: Option<ExecutionGeneration>, why: &str) -> Self {
        Self {
            end: AdapterEnd::NotStarted { message },
            left: Left {
                reclaimed: false,
                unclear: vec![format!(
                    "the host did not take the job of the adapter ({why}), so it proved nothing \
                     about it"
                )],
                ..Left::default()
            },
            proof: None,
            generation,
            tally: None,
            code: 1,
        }
    }
}

/// Why a running adapter is to end.
enum Trigger {
    AdapterEnded,
    OwnerGone,
}

impl Run<'_> {
    /// Steps 3 to 6.
    fn supervise(&self) -> Outcome {
        const UNOPENED: &str = "it never opened it";
        let (generation, nonce) = match self.ask() {
            Ok(asked) => asked,
            Err(error) => return Outcome::not_started(error.to_string(), None, UNOPENED),
        };
        (self.reached)(Stage::Requested);
        if let Err(message) = self.await_ready(generation, &nonce) {
            return Outcome::not_started(message, None, UNOPENED);
        }
        (self.reached)(Stage::Granted);
        let granted = Some(generation);
        if let Err(message) = self.check_files() {
            return Outcome::not_started(message, granted, UNOPENED);
        }
        let binding = Binding {
            session: self.session.clone(),
            adapter: self.number,
            nonce: self.nonce.clone(),
            generation,
            boot: self.boot.to_owned(),
        };
        let mut tally = match Tally::open(binding.clone(), self.same.clone()) {
            Ok(Some(tally)) => tally,
            Ok(None) => {
                let message = "the owner of the session had ended the job of the adapter";
                return Outcome::not_started(message.into(), granted, "nothing had it any more");
            }
            Err(error) => {
                // It may have opened the job and found it unfit (O-4 of DBG1_WC3B2_REVIEW_R1.md).
                let message = format!("the job of the adapter cannot be used: {error}");
                let why = format!("it could not open it or refused it: {error}");
                return Outcome::not_started(message, granted, &why);
            }
        };

        // From here on every way out ends the job.
        let granted_to = Granted {
            directory: self.directory,
            request: self.request,
            binding: &binding,
            nonce: &nonce,
        };
        let (end, code) = self.run_adapter(&granted_to, &mut tally);
        let deadline = Deadline::after(self.limits.end);
        (self.reached)(Stage::Ending);
        let settlement = tally.settle(deadline.at());
        (self.reached)(Stage::Settled);
        let (left, proof) = left(settlement, &binding);
        Outcome {
            end,
            left,
            proof,
            generation: granted,
            tally: Some(tally),
            code,
        }
    }

    /// Asks for the first generation that has no request yet. A refused number is not used again.
    fn ask(&self) -> io::Result<(ExecutionGeneration, Nonce)> {
        let nonce = Nonce::random()?;
        for number in 1..=NUMBERS {
            let generation = ExecutionGeneration(number);
            let request = GenerationRequest {
                session: self.session.clone(),
                adapter: self.number,
                adapter_nonce: self.nonce.clone(),
                generation,
                nonce: nonce.clone(),
            };
            match self
                .directory
                .generations
                .publish(&numbered(number, "request"), &request)
            {
                Ok(()) => return Ok((generation, nonce)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other(
            "the session asked for too many generations",
        ))
    }

    /// Waits for the owner's answer to exactly this request, and takes it only if it permits a start
    /// in the job of this adapter.
    fn await_ready(&self, generation: ExecutionGeneration, nonce: &Nonce) -> Result<(), String> {
        let deadline = Instant::now() + self.limits.ready;
        let name = numbered(generation.0, "ready");
        loop {
            let trouble = match self.directory.generations.read::<Ready>(&name) {
                Ok(Some(ready)) => return self.permits(&ready, generation, nonce),
                Ok(None) => None,
                // A complete file that is no answer will not become one.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    return Err(format!("the answer of atc is invalid: {error}"));
                }
                Err(error) => Some(error),
            };
            match is_locked(&self.directory.owner_lock()) {
                Ok(true) => {}
                Ok(false) => return Err("atc has ended".into()),
                Err(error) => return Err(format!("atc cannot be looked at: {error}")),
            }
            if Instant::now() >= deadline {
                return Err(match trouble {
                    Some(error) => format!("the answer of atc cannot be read: {error}"),
                    None => "atc did not answer in time".into(),
                });
            }
            std::thread::sleep(POLL);
        }
    }

    fn permits(
        &self,
        ready: &Ready,
        generation: ExecutionGeneration,
        nonce: &Nonce,
    ) -> Result<(), String> {
        if ready.nonce != *nonce {
            return Err("the answer belongs to another request".into());
        }
        if ready.session != *self.session
            || ready.adapter != self.number
            || ready.generation != generation
        {
            return Err("the answer belongs to another adapter".into());
        }
        match &ready.answer {
            ReadyAnswer::Refused { message } if message.is_empty() => {
                Err("atc refused to start the program".into())
            }
            ReadyAnswer::Refused { message } => Err(message.clone()),
            ReadyAnswer::Launch {
                grant: Grant::Job { job },
            } if *job == job_name(self.session, self.number) => Ok(()),
            ReadyAnswer::Launch {
                grant: Grant::Job { .. },
            } => Err("atc named the job of another adapter".into()),
            ReadyAnswer::Launch { .. } => {
                Err("atc gave a permission that this host does not know".into())
            }
        }
    }

    /// What the program will use is still what was prepared.
    fn check_files(&self) -> Result<(), String> {
        let input = self.directory.root.file(SessionDir::INPUT);
        match std::fs::symlink_metadata(&input) {
            Ok(metadata)
                if metadata.is_file()
                    && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {}
            Ok(_) => return Err("the input of the program is not a regular file".into()),
            Err(error) => return Err(format!("the input of the program cannot be read: {error}")),
        }
        prepare::check_unchanged(&self.request.source, &self.request.source_sha256)
    }

    /// Steps 4 and 5, and the wait of step 6: how the adapter ended, and the exit code for the host.
    /// Whatever it started is in the job when this returns, and the job is not ended yet.
    fn run_adapter(&self, granted: &Granted<'_>, tally: &mut Tally) -> (AdapterEnd, u8) {
        let not_started = |message: String| (AdapterEnd::NotStarted { message }, 1);
        let mut program = match self.adapter.program(granted) {
            Ok(program) => program,
            Err(error) => {
                return not_started(format!("the debug adapter cannot be found: {error}"));
            }
        };
        if let Some(problem) = outside_of_session(&program.directory, self.directory) {
            return not_started(format!("the debug adapter {problem}"));
        }
        let (stdin, stdout, stderr) = (io::stdin(), io::stdout(), io::stderr());
        let launch = Launch {
            program: &program.path,
            arguments: &program.arguments,
            directory: &program.directory,
            environment: &program.environment,
            stdin: stdin.as_handle(),
            stdout: stdout.as_handle(),
            stderr: stderr.as_handle(),
        };
        let suspended = Suspended::create(tally.job(), &launch);
        program.kept_until_created.clear();
        let suspended = match suspended {
            Ok(suspended) => suspended,
            Err(error) => {
                return not_started(format!("the debug adapter cannot be started: {error}"));
            }
        };
        (self.reached)(Stage::Created);
        // Until it is resumed, dropping `suspended` ends the process.
        let process = match suspended.process() {
            Ok(process) => process,
            Err(error) => {
                return not_started(format!("the debug adapter cannot be identified: {error}"));
            }
        };
        tally.hold(&process);
        let recorded = self.directory.adapters.publish(
            &numbered(self.number.0, "process"),
            &AdapterProcess {
                process: process.id(),
            },
        );
        if let Err(error) = recorded {
            return not_started(format!("the debug adapter cannot be recorded: {error}"));
        }
        (self.reached)(Stage::Recorded);
        match is_locked(&self.directory.owner_lock()) {
            Ok(true) => {}
            Ok(false) => return not_started("the owner of the session is gone".into()),
            Err(error) => {
                return not_started(format!(
                    "the owner of the session cannot be looked at: {error}"
                ));
            }
        }
        if let Err(error) = suspended.resume() {
            return not_started(format!("the debug adapter cannot be resumed: {error}"));
        }
        let watched = release_standard_streams().and_then(|()| {
            (self.reached)(Stage::Running);
            self.watch(&process, tally)
        });
        let unwatched = |message: String| (AdapterEnd::Unwatched { message }, 1);
        match watched {
            Ok(Trigger::OwnerGone) => (
                AdapterEnd::Stopped {
                    cause: StopCause::OwnerGone,
                },
                1,
            ),
            Ok(Trigger::AdapterEnded) => match process.exit_code() {
                // The code as the system has it: an exception is a negative number then.
                Ok(Some(code)) => (
                    AdapterEnd::Exited { code: code as i32 },
                    u8::try_from(code).unwrap_or(1),
                ),
                Ok(None) => unwatched("the debug adapter ended without an exit code".into()),
                Err(error) => unwatched(error.to_string()),
            },
            Err(error) => unwatched(error.to_string()),
        }
    }

    /// Waits until the adapter ended or the owner is gone, and holds every member that the job
    /// lists meanwhile.
    fn watch(&self, process: &Process, tally: &mut Tally) -> io::Result<Trigger> {
        let owner = self.directory.owner_lock();
        loop {
            if process.wait(POLL)? {
                return Ok(Trigger::AdapterEnded);
            }
            if !is_locked(&owner)? {
                // An adapter that ended before this process could end it ended by itself.
                return Ok(if process.has_ended()? {
                    Trigger::AdapterEnded
                } else {
                    Trigger::OwnerGone
                });
            }
            tally.look();
        }
    }
}

/// What the host records about the processes of its job (S-4 of DBG1_WC3B1_REVIEW_R1.md), and how
/// it proved their end. They are gone only by a proof of this host's own ledger about the job of
/// `binding`: of this session, number, generation, and start of Windows, and of the nonce that this
/// host registered with. A proof that came after its deadline is still one, and nothing waits for
/// this record: it says so, and nothing with a deadline rests on it.
fn left(settlement: Settlement, binding: &Binding) -> (Left, Option<HostProof>) {
    match settlement {
        Settlement::Proven(proof)
            if proof.prover() == Prover::Host && proof.binding() == binding =>
        {
            let made = HostProof {
                members: proof.members(),
                support: proof.support(),
                in_time: proof.is_in_time(),
            };
            let left = Left {
                reclaimed: true,
                ..Left::default()
            };
            (left, Some(made))
        }
        Settlement::Proven(proof) => {
            let left = Left {
                reclaimed: false,
                unclear: vec![format!(
                    "a proof by the {:?} about {:?} is not this host's own about its job",
                    proof.prover(),
                    proof.binding()
                )],
                ..Left::default()
            };
            (left, None)
        }
        Settlement::Unproven {
            running,
            mut unclear,
        } => {
            if running.is_empty() && unclear.is_empty() {
                unclear.push("the end of the processes of the job was not proved".into());
            }
            let left = Left {
                reclaimed: false,
                running,
                unclear,
                ..Left::default()
            };
            (left, None)
        }
    }
}

/// Lets go of the standard input and output, which only the adapter uses from now on, so that the
/// editor and the adapter notice at once when the other one closes its end. Standard error stays,
/// for what this process has to say.
fn release_standard_streams() -> io::Result<()> {
    let null = File::options().read(true).write(true).open("NUL")?;
    // SAFETY: plain system calls. The standard handles were given to this process, and nothing in
    // it uses them on another thread.
    let (input, output, error) = unsafe {
        (
            GetStdHandle(STD_INPUT_HANDLE),
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        )
    };
    // A handle that another stream still uses stays open; one that the input and the output share is
    // closed with the output, once neither uses it.
    let streams = [
        (STD_INPUT_HANDLE, input, input == output || input == error),
        (STD_OUTPUT_HANDLE, output, output == error),
    ];
    for (stream, old, is_shared) in streams {
        let replacement = null.try_clone()?.into_raw_handle();
        // SAFETY: the replacement is open; the stream owns it from now on.
        if unsafe { SetStdHandle(stream, replacement) } == 0 {
            let failure = io::Error::last_os_error();
            // SAFETY: still owned here.
            drop(unsafe { OwnedHandle::from_raw_handle(replacement) });
            return Err(failure);
        }
        if !old.is_null() && old != INVALID_HANDLE_VALUE && !is_shared {
            // SAFETY: the handle was the stream's, and no stream has it any more.
            unsafe { CloseHandle(old) };
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
