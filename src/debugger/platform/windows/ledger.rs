//! Which processes ever were in a job, held from the moment they are found until their end is
//! proved. [`Job::end`] alone cannot prove that (R2-1 of DBG1-WC-2): a member that may not be
//! looked at, and that somebody else told to end before, is overlooked. A ledger holds every
//! member from when it appears, whatever the member does with its rights later, and compares how
//! many it holds with how many the job counted.
//!
//! - The owner's [`Ledger`] hears of every new member from the job itself, through a completion
//!   port that is attached right after the job is made, before anything may run in it.
//! - A host's [`Tally`] holds what it started, what was recorded, and what it finds in the job when
//!   it looks. A member that started and ended between two looks is missed, and then nothing is
//!   proved. Same rules, fewer chances.
//!
//! The rules of both (DBG1_WC3_DESIGN.md, conditions of approval):
//!
//! - A process is entered only once it is known to be in the job, by its handle and its identity
//!   (number and start time), never by its number alone. Entering it again changes nothing.
//! - Handles are held until the ledger is dropped, also after the process has ended, so that no
//!   number is used again meanwhile and nothing is counted twice.
//! - Whether a process has ended is asked of its handle. Reports that a process exited are not
//!   used: they come before the end, or not at all (DBG1_WC3_MEASUREMENTS.md 2.3).
//! - A reported number that no process has, or that another process has now, is not an ended
//!   member. It is something that cannot be told, and it is never taken back.
//! - Too many members, a counter that overflows, a reader that stopped: nothing is proved.
//!
//! A [`Proof`] is made here and nowhere else, and only if all of this holds at once: the job came
//! from where it should and was watched before anything joined it, [`Job::end`] confirmed it, the
//! job is still closed and nobody else starts processes in it, every member that the job counted
//! is held and has ended, and the processes involved run with the same account.
//!
//! A ledger is bound from its start to one job of one session ([`Binding`]) and to the match of
//! accounts for that adapter ([`SameAccount`]), and its proof carries that binding. Whatever records
//! a proof takes the session, the adapter, the generation, the nonce, and the start of Windows from
//! there and compares them with its own, so that a proof is never recorded for another job (S-2 to
//! S-4 of DBG1_WC3B1_REVIEW_R1.md). A host does not even name its job: [`Tally::open`] opens the one
//! of its binding. A proof also says whether it came in time: one that came after the deadline
//! that the end was given is still one that every process has ended, but nothing that had to happen
//! by then may rest on it (S-6).
//!
//! Both kinds of proof rest on behaviour of Windows that is not documented, part of which
//! [`Job::end`] relies on too, so the two checks are not independent there: that a process does not
//! end while one of its calls still makes a child, and that a closed job refuses every new member
//! (DBG1_WC3_DESIGN.md 2.3). The counts rest on `TotalProcesses`, which is documented, but whose
//! exact counting of refused starts is not.

use std::collections::HashMap;
use std::io;
use std::os::windows::io::{AsHandle as _, AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED, PostQueuedCompletionStatus,
};
use windows_sys::Win32::System::SystemServices::JOB_OBJECT_MSG_NEW_PROCESS;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, INFINITE, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

use super::account::{Account, SameAccount, Support};
use super::job::{Ending, Job, Origin, job_name};
use super::process::Process;
use crate::debugger::bridge::ProcessId;
use crate::debugger::types::{AdapterInstanceId, ExecutionGeneration, Nonce, SessionId};

/// How many members one job may have had. Each one is held until the end is proved, and one that
/// has ended still costs about 5 to 8 KB of kernel memory and 65 to 82 KB of commit
/// (DBG1_WC3_MEASUREMENTS.md 6). A program for a contest has one or two besides the debugger.
pub(in crate::debugger) const MEMBER_LIMIT: usize = 1024;

/// How many reasons are kept word for word; the others are only counted.
const REASONS: usize = 32;

/// The pause between two looks at members that are missing or have not ended.
const PAUSE: Duration = Duration::from_millis(5);

/// The completion key that stops the reader. Jobs have the others.
const STOP: usize = 0;

/// Which job a ledger is about: the one of `adapter` in `session`, made for `generation`, while
/// Windows ran since `boot`. `nonce` is the one that the host of the adapter registered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::debugger) struct Binding {
    pub(in crate::debugger) session: SessionId,
    pub(in crate::debugger) adapter: AdapterInstanceId,
    pub(in crate::debugger) nonce: Nonce,
    pub(in crate::debugger) generation: ExecutionGeneration,
    pub(in crate::debugger) boot: String,
}

impl Binding {
    /// The name of the job.
    pub(in crate::debugger) fn job(&self) -> String {
        job_name(&self.session, self.adapter)
    }

    /// Whether `same` was checked for the host of this adapter.
    fn admits(&self, same: &SameAccount) -> io::Result<()> {
        if *same.session() == self.session && same.adapter() == self.adapter {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the accounts were compared for another adapter",
        ))
    }
}

/// That every process that ever was in a job has ended, and that no other one can join it. Only
/// this module makes one; see there for what that takes. It cannot be copied: whoever uses it
/// takes it.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) struct Proof {
    prover: Prover,
    binding: Binding,
    members: usize,
    account: Account,
    support: Support,
    in_time: bool,
}

/// Who proved it, and so how it heard of the members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::debugger) enum Prover {
    /// The owner, which the job told of every process that joined it from its start.
    Owner,
    /// A host, which held what it started, what was recorded, and what it found in the job.
    Host,
}

impl Proof {
    pub(in crate::debugger) fn prover(&self) -> Prover {
        self.prover
    }

    pub(in crate::debugger) fn adapter(&self) -> AdapterInstanceId {
        self.binding.adapter
    }

    /// The job that this is about.
    pub(in crate::debugger) fn binding(&self) -> &Binding {
        &self.binding
    }

    /// Whether it was made by the deadline that the end was given. One that came later is still a
    /// proof, but not for what had to be done by then.
    pub(in crate::debugger) fn is_in_time(&self) -> bool {
        self.in_time
    }

    /// How many processes were in the job.
    pub(in crate::debugger) fn members(&self) -> usize {
        self.members
    }

    pub(in crate::debugger) fn account(&self) -> &Account {
        &self.account
    }

    /// Whether it was made in a configuration that has been verified. An elevated one has not.
    pub(in crate::debugger) fn is_verified(&self) -> bool {
        self.support == Support::Standard
    }

    /// The configuration that it was made in.
    pub(in crate::debugger) fn support(&self) -> Support {
        self.support
    }
}

/// How the end of the processes of a job came out.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) enum Settlement {
    Proven(Proof),
    /// Nothing may be concluded from this, not even if nothing is known to run.
    Unproven {
        /// Members that had not ended at the limit.
        running: Vec<ProcessId>,
        /// What else could not be told.
        unclear: Vec<String>,
    },
}

impl Settlement {
    fn unproven(unclear: Vec<String>) -> Self {
        Self::Unproven {
            running: Vec::new(),
            unclear,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What both kinds of ledgers hold.

/// The members of one job that a ledger holds, and what it could not tell.
#[derive(Debug)]
struct Members {
    held: Vec<Process>,
    /// What could not be told about something that may be a member. Never taken back.
    unclear: Vec<String>,
    /// Reasons beyond those that are kept.
    more: usize,
    /// How many times a process was offered, for what a test or a reason tells.
    offered: u64,
    limit: usize,
}

/// What became of a process that was offered to a ledger.
#[derive(Debug, PartialEq, Eq)]
enum Entered {
    New,
    /// It was held already.
    Known,
    /// It is not entered, and the reason is kept.
    Refused,
}

/// What a ledger can say about its job now.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Every member that the job counted is held and has ended.
    Complete(usize),
    /// Nothing that comes later can make this a proof.
    Never(Vec<String>),
    /// It may still become one: members are missing, or have not ended.
    Waiting {
        running: Vec<ProcessId>,
        missing: Option<String>,
    },
}

impl Members {
    fn new(limit: usize) -> Self {
        Self {
            held: Vec::new(),
            unclear: Vec::new(),
            more: 0,
            offered: 0,
            limit,
        }
    }

    /// Enters `process` if it is in `job`. `found` says how it was found, for the reason why not.
    fn enter(&mut self, job: &Job, process: Process, found: &str) -> Entered {
        self.count_offer();
        let pid = process.id().pid;
        match job.contains(&process) {
            Ok(true) => {}
            Ok(false) => {
                self.unclear(format!(
                    "process {pid} {found}, but that number belongs to a process outside the job now"
                ));
                return Entered::Refused;
            }
            Err(error) => {
                self.unclear(format!(
                    "process {pid} {found}, but it cannot be asked whether it is in the job: \
                     {error}"
                ));
                return Entered::Refused;
            }
        }
        // While a process is held, its number is its own, so one with the same number is either
        // this one or something that must not be.
        if let Some(known) = self.held.iter().find(|known| known.id().pid == pid) {
            if known.id() == process.id() && known.is_same_as(&process) {
                return Entered::Known;
            }
            self.unclear(format!(
                "process number {pid} stands for two processes of the job"
            ));
            return Entered::Refused;
        }
        if self.held.len() >= self.limit {
            self.unclear(format!(
                "the job had more than {} processes, more than the debugger holds",
                self.limit
            ));
            return Entered::Refused;
        }
        self.held.push(process);
        Entered::New
    }

    /// Something was reported that cannot be entered.
    fn offer_failed(&mut self, reason: String) {
        self.count_offer();
        self.unclear(reason);
    }

    fn count_offer(&mut self) {
        match self.offered.checked_add(1) {
            Some(offered) => self.offered = offered,
            None => self.unclear("the ledger counted more reports than it can".into()),
        }
    }

    fn unclear(&mut self, reason: String) {
        if self.unclear.contains(&reason) {
            return;
        }
        if self.unclear.len() < REASONS {
            self.unclear.push(reason);
        } else {
            self.more = self.more.saturating_add(1);
        }
    }

    fn reasons(&self) -> Vec<String> {
        let mut reasons = self.unclear.clone();
        if self.more > 0 {
            reasons.push(format!("and {} more", self.more));
        }
        reasons
    }

    /// What can be said now, if the job counted `counted` processes.
    fn judge(&self, counted: io::Result<u32>) -> Verdict {
        if !self.unclear.is_empty() {
            return Verdict::Never(self.reasons());
        }
        let counted = match counted {
            Ok(counted) => counted,
            Err(error) => {
                return Verdict::Never(vec![format!(
                    "the job cannot tell how many processes it had: {error}"
                )]);
            }
        };
        let held = self.held.len();
        let missing = match compare(held, counted) {
            std::cmp::Ordering::Greater => {
                return Verdict::Never(vec![format!(
                    "the ledger holds {held} processes, but the job counted only {counted}"
                )]);
            }
            std::cmp::Ordering::Less => Some(format!(
                "the job counted {counted} processes, but the ledger heard of only {held}"
            )),
            std::cmp::Ordering::Equal => None,
        };
        let mut running = Vec::new();
        for process in &self.held {
            match process.has_ended() {
                Ok(true) => {}
                Ok(false) => running.push(process.id()),
                Err(error) => {
                    return Verdict::Never(vec![format!(
                        "process {} cannot be asked whether it has ended: {error}",
                        process.id().pid
                    )]);
                }
            }
        }
        match (running.is_empty(), missing) {
            (true, None) => Verdict::Complete(held),
            (_, missing) => Verdict::Waiting { running, missing },
        }
    }
}

/// Compares how many processes are held with how many the job counted, without converting one
/// into the type of the other.
fn compare(held: usize, counted: u32) -> std::cmp::Ordering {
    (held as u128).cmp(&u128::from(counted))
}

/// How [`conclude`] finds out what it needs.
struct Sources<'a> {
    job: &'a Job,
    members: &'a Mutex<Members>,
    nobody_starts: &'a dyn Fn() -> io::Result<bool>,
    counted: &'a dyn Fn(&Job) -> io::Result<u32>,
    /// Why no more members can be heard of, if that is so.
    deaf: &'a dyn Fn() -> Option<String>,
    /// Whether members that are missing now may still be heard of.
    may_hear_more: bool,
}

/// Why nothing was proved: what ran at the limit, and what else could not be told.
struct Unproved {
    running: Vec<ProcessId>,
    unclear: Vec<String>,
}

impl Unproved {
    fn because(unclear: Vec<String>) -> Self {
        Self {
            running: Vec::new(),
            unclear,
        }
    }
}

/// After [`Job::end`] confirmed: waits until every member that the job counted is held and has
/// ended, then checks once more that nothing joined meanwhile and nothing can join any more.
/// Returns how many members there were.
fn conclude(sources: &Sources<'_>, deadline: Instant) -> Result<usize, Unproved> {
    let left = || deadline.saturating_duration_since(Instant::now());
    loop {
        if let Some(reason) = (sources.deaf)() {
            return Err(Unproved::because(vec![reason]));
        }
        let verdict = match sources.members.lock() {
            Ok(members) => members.judge((sources.counted)(sources.job)),
            Err(_) => Verdict::Never(vec!["the ledger failed".into()]),
        };
        let (running, missing) = match verdict {
            Verdict::Complete(count) => return recheck(sources, count),
            Verdict::Never(reasons) => return Err(Unproved::because(reasons)),
            Verdict::Waiting { running, missing } => (running, missing),
        };
        let gives_up = missing.is_some() && !sources.may_hear_more;
        if gives_up || left().is_zero() {
            let mut unclear = missing.into_iter().collect::<Vec<_>>();
            if !running.is_empty() {
                unclear.push("processes of the job had not ended in time".into());
            }
            return Err(Unproved { running, unclear });
        }
        std::thread::sleep(left().min(PAUSE));
    }
}

/// The last checks before a proof: the job is still closed, nobody else starts processes in it,
/// it counts what it counted before, and the ledger still holds those and nothing unclear.
fn recheck(sources: &Sources<'_>, count: usize) -> Result<usize, Unproved> {
    let failed = |reason: String| Err(Unproved::because(vec![reason]));
    match sources.job.is_closed() {
        Ok(true) => {}
        Ok(false) => return failed("the job does not refuse new members any more".into()),
        Err(error) => {
            return failed(format!(
                "it cannot be told whether the job is closed: {error}"
            ));
        }
    }
    match (sources.nobody_starts)() {
        Ok(true) => {}
        Ok(false) => return failed("the host of the adapter may still start processes".into()),
        Err(error) => {
            return failed(format!(
                "the host of the adapter cannot be looked at: {error}"
            ));
        }
    }
    match (sources.counted)(sources.job) {
        Ok(counted) if compare(count, counted).is_eq() => {}
        Ok(counted) => {
            return failed(format!(
                "the job counted {counted} processes instead of {count} meanwhile"
            ));
        }
        Err(error) => {
            return failed(format!(
                "the job cannot tell how many processes it had: {error}"
            ));
        }
    }
    if let Some(reason) = (sources.deaf)() {
        return failed(reason);
    }
    match sources.members.lock() {
        Ok(members) if members.held.len() == count && members.unclear.is_empty() => Ok(count),
        Ok(members) => Err(Unproved::because(members.reasons())),
        Err(_) => failed("the ledger failed".into()),
    }
}

/// Ends the job, and proves that all of its members have ended, if it can by `deadline`. The
/// deadline is the one of the whole end, and every step gets what is left of it. The last look
/// can still take a moment after it, and a proof that comes then says so.
fn settle(
    sources: &Sources<'_>,
    prover: Prover,
    binding: &Binding,
    same: &SameAccount,
    deadline: Instant,
) -> Settlement {
    if let Err(error) = binding.admits(same) {
        return Settlement::unproven(vec![error.to_string()]);
    }
    let left = deadline.saturating_duration_since(Instant::now());
    let ending = sources.job.end(sources.nobody_starts, left);
    prove(ending, sources, prover, binding, same, deadline)
}

/// The second half of [`settle`], and the only place that makes a [`Proof`]: one that says whether
/// it came by `deadline`, if `ending`, which is what [`Job::end`] found out about this job, is that
/// the end was confirmed, and if [`conclude`] finds nothing against it.
fn prove(
    ending: Ending,
    sources: &Sources<'_>,
    prover: Prover,
    binding: &Binding,
    same: &SameAccount,
    deadline: Instant,
) -> Settlement {
    if let Ending::Unconfirmed { running, unclear } = ending {
        return Settlement::Unproven { running, unclear };
    }
    match conclude(sources, deadline) {
        Ok(members) => Settlement::Proven(Proof {
            prover,
            binding: binding.clone(),
            members,
            account: same.account().clone(),
            support: same.support(),
            in_time: Instant::now() <= deadline,
        }),
        Err(Unproved { running, unclear }) => Settlement::Unproven { running, unclear },
    }
}

// ---------------------------------------------------------------------------------------------
// The owner: one completion port for all jobs of a session.

/// The ledger of an owner. A thread reads the reports of all jobs that it watches from one
/// completion port, and enters every new member at once.
#[derive(Debug)]
pub(in crate::debugger) struct Ledger {
    shared: Arc<Shared>,
    reader: Option<JoinHandle<()>>,
}

#[derive(Debug)]
struct Shared {
    port: OwnedHandle,
    limit: usize,
    state: Mutex<State>,
    #[cfg(test)]
    test: tests::Knobs,
}

#[derive(Debug)]
struct State {
    /// The watched jobs, by their keys.
    jobs: HashMap<usize, Arc<Entry>>,
    next_key: usize,
    /// Why the reader does not read any more. Set once.
    stopped: Option<String>,
}

#[derive(Debug)]
struct Entry {
    job: Job,
    binding: Binding,
    same: SameAccount,
    members: Mutex<Members>,
}

/// A job that a [`Ledger`] watches. Dropping it lets go of the job and of the members it holds.
#[derive(Debug)]
pub(in crate::debugger) struct Watched {
    shared: Arc<Shared>,
    key: usize,
    entry: Arc<Entry>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while the state is held leaves nothing half done in it: each change is one step.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn stop(&self, reason: String) {
        self.lock().stopped.get_or_insert(reason);
    }

    fn stopped(&self) -> Option<String> {
        self.lock().stopped.clone()
    }

    fn post(&self, message: u32, key: usize, value: usize) -> io::Result<()> {
        // SAFETY: an open port. The value takes the place of an operation and is never used as one.
        let posted = unsafe {
            PostQueuedCompletionStatus(
                self.port.as_raw_handle(),
                message,
                key,
                std::ptr::without_provenance::<OVERLAPPED>(value),
            )
        };
        if posted == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Ledger {
    /// Makes the port and starts the thread that reads it.
    pub(in crate::debugger) fn start() -> io::Result<Self> {
        Self::with_limit(MEMBER_LIMIT)
    }

    fn with_limit(limit: usize) -> io::Result<Self> {
        // SAFETY: plain system call that makes a new port.
        let port =
            unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return Err(io::Error::last_os_error());
        }
        let shared = Arc::new(Shared {
            // SAFETY: a successful call returns an owned handle.
            port: unsafe { OwnedHandle::from_raw_handle(port) },
            limit,
            state: Mutex::new(State {
                jobs: HashMap::new(),
                next_key: STOP + 1,
                stopped: None,
            }),
            #[cfg(test)]
            test: tests::Knobs::default(),
        });
        let reader = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("debugger-ledger".into())
                .spawn(move || read(&shared))?
        };
        Ok(Self {
            shared,
            reader: Some(reader),
        })
    }

    /// Starts to hold the members of `job`, which this process has just made under the name of
    /// `binding`, and in which nothing may have been started yet: what joined before was not
    /// reported, so a job that counts a member already is refused. `same` is the match of the
    /// session with the host of the same adapter. Each job has a key of its own, so the members of
    /// one are never taken for those of another.
    pub(in crate::debugger) fn watch(
        &self,
        job: Job,
        binding: Binding,
        same: SameAccount,
    ) -> io::Result<Watched> {
        if job.origin() != Origin::Made {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only a job that this process made can be watched",
            ));
        }
        binding.admits(&same)?;
        let entry = Arc::new(Entry {
            job,
            binding,
            same,
            members: Mutex::new(Members::new(self.shared.limit)),
        });
        let key = {
            let mut state = self.shared.lock();
            if let Some(reason) = &state.stopped {
                return Err(io::Error::other(reason.clone()));
            }
            let key = state.next_key;
            state.next_key = key
                .checked_add(1)
                .ok_or_else(|| io::Error::other("the ledger has no key left"))?;
            state.jobs.insert(key, Arc::clone(&entry));
            key
        };
        // From here on, dropping this lets go of the job.
        let watched = Watched {
            shared: Arc::clone(&self.shared),
            key,
            entry,
        };
        let job = &watched.entry.job;
        job.report_to(self.shared.port.as_handle(), key)?;
        let counted = job.total_processes()?;
        if counted != 0 {
            return Err(io::Error::other(format!(
                "{counted} processes had joined the job before it was watched"
            )));
        }
        Ok(watched)
    }
}

impl Drop for Ledger {
    fn drop(&mut self) {
        // If that fails, the reader is left to wait. It owns what it uses.
        if self.shared.post(0, STOP, 0).is_ok()
            && let Some(reader) = self.reader.take()
        {
            let _ = reader.join();
        }
    }
}

/// Sets why the reader stopped if it did not say so itself, also when it panics.
struct OnStop<'a>(&'a Shared);

impl Drop for OnStop<'_> {
    fn drop(&mut self) {
        self.0
            .stop("the reader of the reports of the jobs stopped unexpectedly".into());
    }
}

/// Reads the reports of the jobs until the ledger is dropped.
fn read(shared: &Shared) {
    let _on_stop = OnStop(shared);
    // Members that end at once are gone if their report waits too long (DBG1_WC3_MEASUREMENTS.md 6).
    // SAFETY: plain system call on the pseudo handle of this thread. It may fail; this goes on.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    loop {
        let (mut message, mut key, mut overlapped) = (0_u32, 0_usize, std::ptr::null_mut());
        // SAFETY: an open port and valid outputs.
        let got = unsafe {
            GetQueuedCompletionStatus(
                shared.port.as_raw_handle(),
                &mut message,
                &mut key,
                &mut overlapped,
                INFINITE,
            )
        };
        if got == 0 {
            let error = io::Error::last_os_error();
            shared.stop(format!("the reports of the jobs cannot be read: {error}"));
            return;
        }
        if key == STOP {
            shared.stop("the ledger was closed".into());
            return;
        }
        #[cfg(test)]
        if key == tests::FAIL {
            panic!("the reader of the ledger fails, as a test asked");
        }
        if message != JOB_OBJECT_MSG_NEW_PROCESS {
            continue;
        }
        // A job that is not watched any more needs nothing.
        let Some(entry) = shared.lock().jobs.get(&key).cloned() else {
            continue;
        };
        // The job puts the number of the process where an operation would be.
        let pid = overlapped as usize;
        #[cfg(test)]
        if shared.test.holds_back(pid) {
            continue;
        }
        entry.take(pid);
    }
}

impl Entry {
    /// Enters the process that the job reported as new.
    fn take(&self, pid: usize) {
        let found = i32::try_from(pid)
            .map_err(|_| io::Error::other("that is no number of a process"))
            .and_then(Process::with_number);
        let Ok(mut members) = self.members.lock() else {
            return;
        };
        match found {
            Ok(Some(process)) => {
                members.enter(&self.job, process, "was reported as a new member");
            }
            Ok(None) => members.offer_failed(format!(
                "process {pid} was reported as a new member, but it had ended before it could be \
                 held"
            )),
            Err(error) => members.offer_failed(format!(
                "process {pid} was reported as a new member, but it cannot be held: {error}"
            )),
        }
    }
}

impl Watched {
    pub(in crate::debugger) fn job(&self) -> &Job {
        &self.entry.job
    }

    pub(in crate::debugger) fn adapter(&self) -> AdapterInstanceId {
        self.entry.binding.adapter
    }

    pub(in crate::debugger) fn binding(&self) -> &Binding {
        &self.entry.binding
    }

    /// Ends every process of the job, and proves that all of them have ended, if that can be done
    /// by `deadline`. `nobody_starts` is what [`Job::end`] takes: whether the host of the adapter
    /// no longer starts processes.
    pub(in crate::debugger) fn settle(
        &self,
        nobody_starts: &dyn Fn() -> io::Result<bool>,
        deadline: Instant,
    ) -> Settlement {
        self.settle_by(nobody_starts, deadline, &Job::total_processes)
    }

    /// `counted` tells how many processes the job had.
    fn settle_by(
        &self,
        nobody_starts: &dyn Fn() -> io::Result<bool>,
        deadline: Instant,
        counted: &dyn Fn(&Job) -> io::Result<u32>,
    ) -> Settlement {
        let sources = Sources {
            job: &self.entry.job,
            members: &self.entry.members,
            nobody_starts,
            counted,
            deaf: &|| self.shared.stopped(),
            may_hear_more: true,
        };
        let entry = &self.entry;
        settle(
            &sources,
            Prover::Owner,
            &entry.binding,
            &entry.same,
            deadline,
        )
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.shared.lock().jobs.remove(&self.key);
    }
}

// ---------------------------------------------------------------------------------------------
// A host: what it started, what was recorded, and what it finds.

/// What a host knows of the members of the job of its adapter. Unlike the [`Ledger`] of the owner,
/// it hears of nothing by itself: a member that started and ended between two looks is never
/// seen, and then the counts differ and nothing is proved.
#[derive(Debug)]
pub(in crate::debugger) struct Tally {
    job: Job,
    binding: Binding,
    same: SameAccount,
    members: Mutex<Members>,
}

impl Tally {
    /// Opens the job of `binding` and starts to hold its members at once, before the host starts
    /// anything in it (S-3 of DBG1_WC3B1_REVIEW_R1.md). `same` is the match of the session with
    /// this host. `None` if nobody has a handle to the job any more: its owner ended it, or never
    /// made it.
    pub(in crate::debugger) fn open(
        binding: Binding,
        same: SameAccount,
    ) -> io::Result<Option<Self>> {
        binding.admits(&same)?;
        let Some(job) = Job::open(&binding.job())? else {
            return Ok(None);
        };
        Self::begin(job, binding, same, MEMBER_LIMIT).map(Some)
    }

    /// Takes a job that nothing has joined yet, and that its owner made for this: it ends with the
    /// last handle, and none of its processes may leave it (O-4 of DBG1_WC3B1_REVIEW_R1.md).
    fn begin(job: Job, binding: Binding, same: SameAccount, limit: usize) -> io::Result<Self> {
        binding.admits(&same)?;
        if !job.is_as_made()? {
            return Err(io::Error::other(
                "the job of the adapter has other limits than its owner gives it",
            ));
        }
        let counted = job.total_processes()?;
        if counted != 0 {
            return Err(io::Error::other(format!(
                "{counted} processes had joined the job before the host held any"
            )));
        }
        Ok(Self {
            job,
            binding,
            same,
            members: Mutex::new(Members::new(limit)),
        })
    }

    pub(in crate::debugger) fn job(&self) -> &Job {
        &self.job
    }

    pub(in crate::debugger) fn binding(&self) -> &Binding {
        &self.binding
    }

    /// Holds a process that the host started.
    pub(in crate::debugger) fn hold(&mut self, process: &Process) {
        let job = &self.job;
        let members = self
            .members
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match process.duplicate() {
            Ok(copy) => {
                members.enter(job, copy, "was started by the host");
            }
            Err(error) => members.offer_failed(format!(
                "process {} was started by the host, but it cannot be held: {error}",
                process.id().pid
            )),
        }
    }

    /// Holds a process that was recorded, if it is still there.
    pub(in crate::debugger) fn hold_recorded(&mut self, recorded: ProcessId) {
        let found = Process::find(recorded);
        let job = &self.job;
        let members = self
            .members
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pid = recorded.pid;
        match found {
            Ok(Some(process)) => {
                members.enter(job, process, "was recorded");
            }
            Ok(None) => members.offer_failed(format!(
                "process {pid} was recorded, but it had ended before it could be held"
            )),
            Err(error) => members.offer_failed(format!(
                "process {pid} was recorded, but it cannot be held: {error}"
            )),
        }
    }

    /// Holds whatever the job lists now.
    pub(in crate::debugger) fn look(&mut self) {
        let numbers = self.job.member_numbers();
        let job = &self.job;
        let members = self
            .members
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let numbers = match numbers {
            Ok(numbers) => numbers,
            Err(error) => {
                members.offer_failed(format!("the members of the job cannot be listed: {error}"));
                return;
            }
        };
        for number in numbers {
            match Process::with_number(number) {
                Ok(Some(process)) => {
                    members.enter(job, process, "was in the list of the job");
                }
                Ok(None) => members.offer_failed(format!(
                    "process {number} was in the list of the job, but it had ended before it \
                     could be held"
                )),
                Err(error) => members.offer_failed(format!(
                    "process {number} was in the list of the job, but it cannot be held: {error}"
                )),
            }
        }
    }

    /// Like [`Watched::settle`]. The host starts nothing any more, and nothing else does.
    pub(in crate::debugger) fn settle(&mut self, deadline: Instant) -> Settlement {
        self.settle_by(deadline, &Job::total_processes)
    }

    fn settle_by(
        &mut self,
        deadline: Instant,
        counted: &dyn Fn(&Job) -> io::Result<u32>,
    ) -> Settlement {
        // What still runs is held before it is told to end, and the job is closed before the last
        // look, so that nothing can join after it (O-3 of DBG1_WC3B1_REVIEW_R1.md). If closing
        // fails, `Job::end` fails at it again and confirms nothing.
        let _ = self.job.close();
        self.look();
        let sources = Sources {
            job: &self.job,
            members: &self.members,
            nobody_starts: &|| Ok(true),
            counted,
            deaf: &|| None,
            may_hear_more: false,
        };
        settle(&sources, Prover::Host, &self.binding, &self.same, deadline)
    }
}

/// Like [`settle`], for a proof that comes after its deadline. Only the proof is late: the end of the
/// job gets `limit`, which is to be ample, since how long that takes depends on the whole system. The
/// deadline of the proof is the moment before the end began, so it has passed without a wait for it.
#[cfg(test)]
fn settle_late(
    sources: &Sources<'_>,
    prover: Prover,
    binding: &Binding,
    same: &SameAccount,
    limit: Duration,
) -> Settlement {
    if let Err(error) = binding.admits(same) {
        return Settlement::unproven(vec![error.to_string()]);
    }
    let passed = Instant::now();
    let ending = sources.job.end(sources.nobody_starts, limit);
    prove(ending, sources, prover, binding, same, passed)
}

#[cfg(test)]
impl Watched {
    /// Like [`Watched::settle`], for a proof that comes after its deadline ([`settle_late`]).
    pub(in crate::debugger) fn settle_late(
        &self,
        nobody_starts: &dyn Fn() -> io::Result<bool>,
        limit: Duration,
    ) -> Settlement {
        let entry = &self.entry;
        let sources = Sources {
            job: &entry.job,
            members: &entry.members,
            nobody_starts,
            counted: &Job::total_processes,
            deaf: &|| self.shared.stopped(),
            may_hear_more: true,
        };
        settle_late(&sources, Prover::Owner, &entry.binding, &entry.same, limit)
    }
}

#[cfg(test)]
impl Tally {
    /// Like [`Tally::settle`], for a proof that comes after its deadline ([`settle_late`]).
    pub(in crate::debugger) fn settle_late(&mut self, limit: Duration) -> Settlement {
        // As in `settle_by`: closed before the last look.
        let _ = self.job.close();
        self.look();
        let sources = Sources {
            job: &self.job,
            members: &self.members,
            nobody_starts: &|| Ok(true),
            counted: &Job::total_processes,
            deaf: &|| None,
            may_hear_more: false,
        };
        settle_late(&sources, Prover::Host, &self.binding, &self.same, limit)
    }
}

#[cfg(test)]
mod tests;
