//! What is left of a session on Windows, what may be concluded from it, and how its adapters ended
//! (DBG1_WC3_DESIGN.md 6, 7, 9, 10, and its conditions of approval in 0.1).
//!
//! **Only proofs say that processes are gone**, and who may rely on which one is fixed:
//!
//! - The owner of a session, while it runs, relies on the proof of its own ledger only
//!   ([`end_generation`]). What a host recorded tells how its adapter ended ([`judge_end`]), never
//!   what is left: a host can be ended before it records anything, and it hears of fewer members
//!   than the owner (N-1 of DBG1_WC3B2_REVIEW_R1.md). A host that has not released its lock may still
//!   be making a process, so ending the job settles nothing then.
//! - A next generation is permitted only on a proof of the owner about the job of the generation
//!   before, made by the deadline of the replacement, and only once the output of that generation
//!   is taken completely ([`replace`]). A record of a host never permits anything: whether it came
//!   in time is no condition of it (N-2).
//! - Once the owner has proved the end of every job that it permitted, and permits nothing more, it
//!   publishes `reclaimed.json` ([`Reclaimed`]) before it removes the session. A later atc takes
//!   that, or the records of hosts whose owner was gone, if they fit the session in every respect,
//!   once nobody holds a lock of the session any more ([`examine`]).
//! - Nothing else proves an end: not that a job name is gone, not that recorded processes have
//!   ended, not that a result is missing, whatever kept the host from publishing it (N-4). A later
//!   atc never opens a job of an earlier session to end it: that would keep the job alive, and
//!   prove nothing without a ledger (6.4).
//!
//! That the session was made before Windows was started again is no proof either, only a reason to
//! look for contradictions (7.1). Removing a session for that reason waits until a real restart and
//! a resume from hibernation have been tried ([`REMOVES_AFTER_RESTART`]).
//!
//! **Time.** Every end gets one [`Deadline`], and each step gets what is left of it, never a limit of
//! its own (S-6 of DBG1_WC3B1_REVIEW_R1.md). What cannot be kept exactly: a call into the system that
//! has begun (listing processes, closing a pipe, renaming a directory) ends when it ends, and the
//! last look of a ledger can come a moment after the deadline. Steps look at the deadline between
//! such calls, and a proof says whether it came in time.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use super::account::{Account, Support};
use super::host::{self, HostResult, HostStarted, SessionAccount, Skipped};
use super::job::{Job, job_name};
use super::ledger::{Binding, Proof, Prover, Settlement, Watched};
use super::lock::{FileLock, is_locked};
use super::pipe::{FINISH_LIMIT, Finished, Sinks};
use super::process::boot_session;
use crate::debugger::bridge::{
    self, AdapterEnd, AdapterProcess, GenerationRequest, Grant, LOST, Lost, PROTOCOL, ProcessId,
    Ready, ReadyAnswer, SESSION, SessionRecord, StopCause, numbered,
};
use crate::debugger::platform::{EditorState, EndEvidence};
use crate::debugger::store::{PrivateDir, SessionDir, Store, Unremoved};
use crate::debugger::types::{AdapterInstanceId, ExecutionGeneration, Nonce, SessionId};

/// From the request of a new generation until nothing of the one before runs any more
/// (DBG1_WINDOWS_SPEC.md 4.4, `Limits::settle`). The end of a session has [`super::job::END_LIMIT`].
pub(in crate::debugger) const REPLACEMENT_LIMIT: Duration = Duration::from_secs(5);

/// How long the owner waits for a host to release its lock, within the deadline of the end.
const HOST_LIMIT: Duration = Duration::from_secs(5);

/// How long the owner waits for the editor to end once an adapter has ended (9.2, row 5).
pub(in crate::debugger) const EDITOR_LIMIT: Duration = Duration::from_millis(500);

/// How long a removal waits for the store lock, like every other process of the debugger.
const STORE_LIMIT: Duration = Duration::from_secs(5);

/// How often a lock is looked at while it is waited for.
const POLL: Duration = Duration::from_millis(20);

/// The owner's record that it proved the end of everything it permitted.
pub(in crate::debugger) const RECLAIMED: &str = "reclaimed.json";

/// Whether a session of an earlier start of Windows is removed once nothing contradicts that its
/// processes ended with it. Not before a real restart and a resume from hibernation were tried with
/// it (DBG1_WC3_DESIGN.md 0.1, decision 4): until then such a session stays, and nothing tells the
/// user to restart Windows either. Tests judge with both values; a simulated start says nothing
/// about a real one.
const REMOVES_AFTER_RESTART: bool = false;

// ---------------------------------------------------------------------------------------------
// Time.

/// The one moment by which an end has to be done. Every step gets what is left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::debugger) struct Deadline(Instant);

impl Deadline {
    pub(in crate::debugger) fn after(limit: Duration) -> Self {
        Self(Instant::now() + limit)
    }

    /// The moment that another part has fixed already, so that both keep to the same one.
    pub(in crate::debugger) fn at_moment(at: Instant) -> Self {
        Self(at)
    }

    pub(in crate::debugger) fn at(self) -> Instant {
        self.0
    }

    pub(in crate::debugger) fn left(self) -> Duration {
        self.0.saturating_duration_since(Instant::now())
    }

    pub(in crate::debugger) fn has_passed(self) -> bool {
        Instant::now() >= self.0
    }

    /// What a step that would take at most `limit` by itself gets: that, or what is left.
    pub(in crate::debugger) fn within(self, limit: Duration) -> Duration {
        self.left().min(limit)
    }
}

// ---------------------------------------------------------------------------------------------
// How an adapter ended.

/// How an adapter ended, from what its host recorded, what the editor announced, and whether the
/// editor is gone (DBG1_WC3_DESIGN.md 9.2). What is left of its processes is another question.
///
/// The editor ends a host on a Stop and records nothing then, so an announcement explains an end
/// without a record, and one that the Stop itself caused (the exit code of a forced end). It never
/// explains away a failure that is known: an adapter that never ran or was not watched, and an exit
/// code in the form of an error status. That form says nothing about why the adapter ended, since a
/// process can end with any code; it only marks a code that a Stop does not cause, so that an
/// announcement that came later cannot hide it.
///
/// An announcement is taken as one before the end only because the editor extension does not send
/// one after an error or an exit of the adapter: that is a condition for the debugger on Windows
/// (WE, DBG1_WC3_DESIGN.md 9.3).
pub(in crate::debugger) fn judge_end(evidence: EndEvidence) -> Option<AdapterEnd> {
    let EndEvidence {
        recorded,
        is_dismissed,
        editor,
    } = evidence;
    let stopped = |cause| Some(AdapterEnd::Stopped { cause });
    match &recorded {
        // 1. A failure that is known.
        Some(
            AdapterEnd::NotStarted { .. }
            | AdapterEnd::Unwatched { .. }
            | AdapterEnd::Signalled { .. },
        ) => recorded,
        // 2.
        Some(AdapterEnd::Exited { code }) if is_error_status(*code) => recorded,
        // 3. What the Stop of the editor ended normally.
        Some(AdapterEnd::Exited { code: 0 } | AdapterEnd::Stopped { .. }) if is_dismissed => {
            recorded
        }
        // 4. What the Stop of the editor caused, or kept the host from recording.
        Some(AdapterEnd::Exited { .. }) | None if is_dismissed => stopped(StopCause::Asked),
        // 5. The editor is gone, and the host with it.
        _ if editor == Some(EditorState::Ended) => stopped(StopCause::EditorGone),
        // 6, and 7: nothing, which is a host that was lost.
        _ => recorded,
    }
}

/// An NTSTATUS of the severity "error": its two highest bits are set, like 0xC0000005.
fn is_error_status(code: i32) -> bool {
    (code as u32) >> 30 == 0b11
}

// ---------------------------------------------------------------------------------------------
// The owner: the end of a generation and its replacement.

/// What the owner found out about the job of an adapter.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) enum EndOfJob {
    /// Its own ledger proved that every process that was in the job has ended.
    Proved(Proof),
    /// The host had not released its lock by the limit. The job was closed and told to end, but a
    /// host that runs may still be making a process in it, so nothing is concluded
    /// (DBG1_WINDOWS_SPEC.md 3.3).
    HostRuns,
    /// Nothing may be concluded, not even if nothing is known to run.
    Unproven {
        running: Vec<ProcessId>,
        unclear: Vec<String>,
    },
}

/// What became of a generation that its owner ended.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) struct Ended {
    /// `None` if nothing was said about the output: then it is not known to be taken completely.
    pub(in crate::debugger) output: Option<Finished>,
    pub(in crate::debugger) job: EndOfJob,
    /// The one deadline that the end had, which a replacement keeps to as well (O-1 of
    /// DBG1_WC3B3_REVIEW_R1.md). Nothing outside this module can give it another one.
    deadline: Deadline,
}

/// The output of a generation that is ended, as its owner has it. It has to say which: forgetting
/// the readers never makes the output complete (O-2 of DBG1_WC3B3_REVIEW_R1.md).
#[derive(Debug)]
pub(in crate::debugger) enum Output {
    /// Its readers, which are finished first.
    Open(Sinks),
    /// What finishing its readers gave before, when the generation expired.
    Done(Finished),
    /// Nothing is known about it. No next generation may rest on this end.
    Unknown,
}

/// Ends a generation as its owner does, all within `deadline` (DBG1_WC3_DESIGN.md 10.3, 10.4): its
/// output first (at most [`FINISH_LIMIT`]), then it waits for the host to release `host_lock` (at
/// most 5 s), and then it ends the job and settles the ledger with what is left. What the host
/// recorded is not asked: only the owner's own proof counts while the owner runs.
pub(in crate::debugger) fn end_generation(
    output: Output,
    watched: &Watched,
    host_lock: &Path,
    deadline: Deadline,
) -> Ended {
    let output = match output {
        Output::Open(sinks) => Some(sinks.finish_within(deadline.within(FINISH_LIMIT))),
        Output::Done(finished) => Some(finished),
        Output::Unknown => None,
    };
    let job = end_job(watched, host_lock, deadline);
    Ended {
        output,
        job,
        deadline,
    }
}

fn end_job(watched: &Watched, host_lock: &Path, deadline: Deadline) -> EndOfJob {
    let released = wait_until_free(host_lock, deadline.within(HOST_LIMIT));
    if !matches!(released, Ok(true)) {
        // Nothing may join any more, and what is in it is told to end. That is all that can be
        // done while the host may still be making a process; it proves nothing.
        let job = watched.job();
        let _ = job.close();
        let _ = job.terminate();
        return match released {
            Err(error) => EndOfJob::Unproven {
                running: Vec::new(),
                unclear: vec![format!(
                    "the host of the adapter cannot be looked at: {error}"
                )],
            },
            Ok(_) => EndOfJob::HostRuns,
        };
    }
    match watched.settle(&|| Ok(!is_locked(host_lock)?), deadline.at()) {
        Settlement::Proven(proof)
            if proof.prover() == Prover::Owner && proof.binding() == watched.binding() =>
        {
            EndOfJob::Proved(proof)
        }
        Settlement::Proven(proof) => EndOfJob::Unproven {
            running: Vec::new(),
            unclear: vec![format!(
                "a proof by the {:?} about {:?} is not the owner's own about this job",
                proof.prover(),
                proof.binding()
            )],
        },
        Settlement::Unproven { running, unclear } => EndOfJob::Unproven { running, unclear },
    }
}

/// Whether the lock at `path` is free, waiting at most for `limit`.
fn wait_until_free(path: &Path, limit: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + limit;
    loop {
        if !is_locked(path)? {
            return Ok(true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(left.min(POLL));
    }
}

/// That the generation before is over in time: what the next one may be permitted on. Only
/// [`replace`] makes one. It keeps the proof that it rests on, for the record of the whole session
/// (C-9 of DBG1_WC3B3_REVIEW_R1.md), and gives it up only once, with itself.
#[derive(Debug)]
#[must_use]
pub(in crate::debugger) struct Replaced {
    proof: Proof,
}

impl Replaced {
    /// How many processes were in the job before.
    pub(in crate::debugger) fn members(&self) -> usize {
        self.proof.members()
    }

    /// The proof about the job before, for [`Reclaimed::new`] alone: it cannot be copied, and no
    /// next generation can be permitted on it again, since only [`end_generation`] makes what
    /// [`replace`] takes.
    pub(in crate::debugger) fn into_proof(self) -> Proof {
        self.proof
    }
}

/// Whether a next generation may start once `ended`, the generation of `before`, is over
/// (DBG1_WINDOWS_SPEC.md 4.4, 15.8.5). Its output must be known to be taken completely: a reader
/// that was left running refuses it, whether or not the pipe could be made again, and so does an
/// output that nobody said anything about. The owner's own ledger must have proved, by the deadline
/// that `ended` was made within, that every process of that job has ended, in a configuration that
/// has been verified; and the permission must not come later either. A proof that came late still
/// says that the processes are gone, but nothing that had to hold by then rests on it. The proof
/// goes on with what this returns.
pub(in crate::debugger) fn replace(ended: Ended, before: &Binding) -> Result<Replaced, String> {
    let Ended {
        output,
        job,
        deadline,
    } = ended;
    match &output {
        Some(Finished::Complete) => {}
        Some(Finished::Detached(lingering)) => {
            return Err(format!(
                "the output of the generation before was not taken completely: the readers of \
                 {:?} did not stop",
                lingering.streams()
            ));
        }
        None => {
            return Err(
                "the output of the generation before is not known to be taken completely".into(),
            );
        }
    }
    let proof = match job {
        EndOfJob::Proved(proof) => proof,
        EndOfJob::HostRuns => return Err("the host of the adapter before has not ended".into()),
        EndOfJob::Unproven { running, unclear } => {
            return Err(format!(
                "the end of the generation before was not proved: {}",
                describe(&running, &unclear)
            ));
        }
    };
    if proof.prover() != Prover::Owner || proof.binding() != before {
        return Err(format!(
            "a proof by the {:?} about {:?} is not the owner's own about the generation before",
            proof.prover(),
            proof.binding()
        ));
    }
    if !proof.is_verified() {
        return Err(
            "the end of the generation before was proved in a configuration that has not been \
             verified"
                .into(),
        );
    }
    if !proof.is_in_time() {
        return Err("the end of the generation before was proved only after the limit".into());
    }
    if deadline.has_passed() {
        return Err("the limit for the end of the generation before has passed".into());
    }
    Ok(Replaced { proof })
}

fn describe(running: &[ProcessId], unclear: &[String]) -> String {
    let mut parts = unclear.to_vec();
    if !running.is_empty() {
        let numbers = running.iter().map(|process| process.pid.to_string());
        parts.push(format!(
            "processes still ran: {}",
            numbers.collect::<Vec<_>>().join(", ")
        ));
    }
    if parts.is_empty() {
        parts.push("no reason was given".into());
    }
    parts.join("; ")
}

// ---------------------------------------------------------------------------------------------
// The owner: what it permitted, and its record that all of it ended.

/// The jobs in which the owner of a session permitted a start. The owner enters each one before it
/// publishes the permission; once it is closed, nothing is permitted any more, and what it holds is
/// final (DBG1_WC3_DESIGN.md 0.1, decision 6).
#[derive(Debug)]
pub(in crate::debugger) struct Grants {
    session: SessionId,
    boot: String,
    account: Account,
    granted: Vec<Binding>,
}

/// The permissions of a session once there are no more.
#[derive(Debug)]
pub(in crate::debugger) struct Closed(Grants);

impl Grants {
    pub(in crate::debugger) fn new(record: &SessionAccount) -> Self {
        Self {
            session: record.record.session.clone(),
            boot: record.record.boot.clone(),
            account: record.account.clone(),
            granted: Vec::new(),
        }
    }

    /// Enters a start in the job of `binding`, before it is permitted. An adapter has one
    /// generation on Windows, so it is permitted one start.
    pub(in crate::debugger) fn enter(&mut self, binding: &Binding) -> io::Result<()> {
        if binding.session != self.session || binding.boot != self.boot {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the job belongs to another session",
            ));
        }
        if self
            .granted
            .iter()
            .any(|granted| granted.adapter == binding.adapter)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("adapter {} was permitted a start before", binding.adapter),
            ));
        }
        self.granted.push(binding.clone());
        Ok(())
    }

    /// Nothing is permitted any more.
    pub(in crate::debugger) fn close(self) -> Closed {
        Closed(self)
    }
}

/// `reclaimed.json`: the owner proved that every process of every job that it permitted has ended
/// (DBG1_WC3_DESIGN.md 6.3). A later atc that finds the session, because removing it failed, takes
/// it as stopped by this.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct Reclaimed {
    pub(in crate::debugger) protocol: u32,
    pub(in crate::debugger) session: SessionId,
    pub(in crate::debugger) boot: String,
    /// Of the session, and of each host that a proof was made with.
    pub(in crate::debugger) account: Account,
    pub(in crate::debugger) adapters: Vec<ReclaimedAdapter>,
}

/// The proof about the job of one adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::debugger) struct ReclaimedAdapter {
    pub(in crate::debugger) adapter: AdapterInstanceId,
    /// The nonce of its `started`.
    pub(in crate::debugger) nonce: Nonce,
    pub(in crate::debugger) generation: ExecutionGeneration,
    pub(in crate::debugger) job: String,
    pub(in crate::debugger) members: usize,
}

impl Reclaimed {
    /// The record of `proofs`, one for each job that was permitted and for no other, each a proof
    /// of the owner's own ledger about exactly that job, made with the account of the session in a
    /// configuration that has been verified. Takes the proofs. Whether they came in time does not
    /// matter: this says only that the processes are gone.
    pub(in crate::debugger) fn new(closed: Closed, proofs: Vec<Proof>) -> Result<Self, String> {
        let Grants {
            session,
            boot,
            account,
            granted,
        } = closed.0;
        let mut adapters: Vec<ReclaimedAdapter> = Vec::new();
        for proof in proofs {
            let adapter = proof.adapter();
            if proof.prover() != Prover::Owner {
                return Err(format!(
                    "adapter {adapter}: a proof of its host is not one of the owner"
                ));
            }
            if !proof.is_verified() {
                return Err(format!(
                    "adapter {adapter}: proved in a configuration that has not been verified"
                ));
            }
            if *proof.account() != account {
                return Err(format!(
                    "adapter {adapter}: proved with another account than the session's"
                ));
            }
            let binding = proof.binding();
            if !granted.contains(binding) {
                return Err(format!(
                    "adapter {adapter}: the proof is about a job that was not permitted: \
                     {binding:?}"
                ));
            }
            if adapters.iter().any(|known| known.adapter == adapter) {
                return Err(format!("adapter {adapter}: proved twice"));
            }
            adapters.push(ReclaimedAdapter {
                adapter,
                nonce: binding.nonce.clone(),
                generation: binding.generation,
                job: binding.job(),
                members: proof.members(),
            });
        }
        let missing = granted
            .iter()
            .filter(|granted| {
                !adapters
                    .iter()
                    .any(|known| known.adapter == granted.adapter)
            })
            .map(|granted| granted.adapter.to_string())
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(format!(
                "the end of the job of adapter {} was not proved",
                missing.join(", ")
            ));
        }
        adapters.sort_by_key(|known| known.adapter);
        Ok(Self {
            protocol: PROTOCOL,
            session,
            boot,
            account,
            adapters,
        })
    }

    /// Publishes this into the session, complete, the way every record is. Then the session may be
    /// removed. `directory` must be the one of this session (O-3 of DBG1_WC3B3_REVIEW_R1.md).
    pub(in crate::debugger) fn publish(&self, directory: &SessionDir) -> io::Result<Stop> {
        if !is_of(directory, &self.session) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the record of a session was to be published into another one",
            ));
        }
        directory.root.publish(RECLAIMED, self)?;
        Ok(Stop {
            session: self.session.clone(),
            why: Why::Proved,
        })
    }

    /// Whether this proves the end of the session of `record`, in which `granted` were permitted.
    fn fits(
        &self,
        record: &SessionAccount,
        granted: &BTreeMap<AdapterInstanceId, Granted>,
    ) -> Result<(), String> {
        if self.protocol != PROTOCOL {
            return Err(format!("another version wrote it ({})", self.protocol));
        }
        if self.session != record.record.session {
            return Err("it is about another session".into());
        }
        if self.boot != record.record.boot {
            return Err("it is about another start of Windows".into());
        }
        if self.account != record.account {
            return Err("it was made with another account than the session's".into());
        }
        if self.account.support() != Ok(Support::Standard) {
            return Err("it was made in a configuration that has not been verified".into());
        }
        let mut seen = BTreeSet::new();
        for proved in &self.adapters {
            let adapter = proved.adapter;
            if !seen.insert(adapter) {
                return Err(format!("adapter {adapter} is in it twice"));
            }
            let Some(permitted) = granted.get(&adapter) else {
                return Err(format!("adapter {adapter} was never permitted a start"));
            };
            let job = job_name(&self.session, adapter);
            if proved.generation != permitted.generation
                || proved.nonce != permitted.nonce
                || proved.job != job
                || permitted.job.as_deref() != Some(job.as_str())
            {
                return Err(format!(
                    "what it says of adapter {adapter} is about another job"
                ));
            }
        }
        let missing = granted
            .keys()
            .filter(|adapter| !seen.contains(adapter))
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(format!(
                "it says nothing about adapter {}, which was permitted a start",
                missing.join(", ")
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// A later atc: what it reads of an earlier session.

/// A file of an earlier session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::debugger) enum Found<T> {
    Missing,
    Present(T),
    /// It is there, but not complete, not of this version, or not of the expected form. That is
    /// never taken for a missing one.
    Unreadable(String),
}

impl<T> Found<T> {
    fn is_there(&self) -> bool {
        !matches!(self, Self::Missing)
    }

    fn unreadable(&self) -> Option<&str> {
        match self {
            Self::Unreadable(error) => Some(error),
            _ => None,
        }
    }
}

fn found<T: DeserializeOwned>(directory: &PrivateDir, name: &str) -> Found<T> {
    match directory.read::<T>(name) {
        Ok(Some(value)) => Found::Present(value),
        Ok(None) => Found::Missing,
        Err(error) => Found::Unreadable(error.to_string()),
    }
}

/// A lock of an earlier session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::debugger) enum LockState {
    Missing,
    Free,
    Held,
    /// It could not be looked at. Never taken for free.
    Unknown(String),
}

fn lock_state(path: &Path) -> LockState {
    match is_locked(path) {
        Ok(true) => LockState::Held,
        Ok(false) => LockState::Free,
        Err(error) if error.kind() == io::ErrorKind::NotFound => LockState::Missing,
        Err(error) => LockState::Unknown(error.to_string()),
    }
}

/// The records of one adapter number.
#[derive(Debug)]
pub(in crate::debugger) struct AdapterRecords {
    lock: LockState,
    started: Found<HostStarted>,
    skipped: Found<Skipped>,
    result: Found<HostResult>,
    process: Found<AdapterProcess>,
}

/// Everything that a later atc reads of an earlier session: its files and its locks, and nothing
/// of a process or a job.
#[derive(Debug)]
pub(in crate::debugger) struct Records {
    session: SessionId,
    owner: LockState,
    files: LockState,
    build: LockState,
    /// What a session of this version records. Missing, unreadable, or of another version: why not.
    record: Result<SessionAccount, String>,
    lost: Found<Lost>,
    reclaimed: Found<Reclaimed>,
    /// By number.
    adapters: Result<BTreeMap<u32, AdapterRecords>, String>,
    /// Answers to requests for generations, by number. Fails if one cannot be read.
    readies: Result<Vec<(u32, Ready)>, String>,
    /// Requests for generations, by number. Fails if one cannot be read.
    requests: Result<Vec<(u32, GenerationRequest)>, String>,
}

impl Records {
    /// Reads the session `session` of `sessions`. An error means that not even its directory could
    /// be opened.
    pub(in crate::debugger) fn read(
        sessions: &PrivateDir,
        session: &SessionId,
    ) -> Result<Self, String> {
        let root = sessions
            .open_child(session.as_str())
            .map_err(|error| error.to_string())?;
        // Before anything that depends on the version: every version locks this file.
        let owner = lock_state(&root.file(SessionDir::OWNER_LOCK));
        let record = SessionRecord::read(&root).and_then(|_| {
            root.read::<SessionAccount>(SESSION)
                .map_err(|error| format!("its record is incomplete: {error}"))?
                .ok_or_else(|| "it has no record".to_owned())
        });
        let child = |name: &str| {
            root.open_child(name)
                .map_err(|error| format!("{name} cannot be opened: {error}"))
        };
        let adapters = child("adapters").and_then(|directory| adapter_records(&directory));
        let generations = child("gen");
        let generations = generations.as_ref().map_err(Clone::clone);
        Ok(Self {
            session: session.clone(),
            owner,
            files: lock_state(&root.file(SessionDir::FILES_LOCK)),
            build: lock_state(&root.file(SessionDir::BUILD_LOCK)),
            record,
            lost: found(&root, LOST),
            reclaimed: found(&root, RECLAIMED),
            adapters,
            readies: generations
                .clone()
                .and_then(|directory| numbered_records(directory, "ready")),
            requests: generations.and_then(|directory| numbered_records(directory, "request")),
        })
    }
}

fn adapter_records(directory: &PrivateDir) -> Result<BTreeMap<u32, AdapterRecords>, String> {
    let names = directory.names().map_err(|error| error.to_string())?;
    let kinds = ["started", "skipped", "result", "process"];
    let mut numbers = bridge::numbers(&names, "lock")
        .into_iter()
        .collect::<BTreeSet<_>>();
    for kind in kinds {
        numbers.extend(bridge::numbers(&names, &format!("{kind}.json")));
    }
    // No host takes a number beyond these, and nothing could look up the job of one after a
    // restart, so such a record contradicts the rest (O-4 of DBG1_WC3B3_REVIEW_R1.md).
    if let Some(number) = numbers.iter().find(|&&number| number > host::NUMBERS) {
        return Err(format!(
            "it has records of adapter {number}, beyond the {} that a session can have",
            host::NUMBERS
        ));
    }
    Ok(numbers
        .into_iter()
        .map(|number| {
            let adapter = AdapterInstanceId(number);
            let file = |kind| numbered(number, kind);
            let records = AdapterRecords {
                lock: lock_state(&directory.file(&bridge::adapter_lock(adapter))),
                started: found(directory, &file("started")),
                skipped: found(directory, &file("skipped")),
                result: found(directory, &file("result")),
                process: found(directory, &file("process")),
            };
            (number, records)
        })
        .collect())
}

fn numbered_records<T: DeserializeOwned>(
    directory: &PrivateDir,
    kind: &str,
) -> Result<Vec<(u32, T)>, String> {
    let names = directory.names().map_err(|error| error.to_string())?;
    let mut records = Vec::new();
    for number in bridge::numbers(&names, &format!("{kind}.json")) {
        let name = numbered(number, kind);
        match found::<T>(directory, &name) {
            Found::Present(record) => records.push((number, record)),
            Found::Missing => {}
            Found::Unreadable(error) => return Err(format!("{name} cannot be read: {error}")),
        }
    }
    Ok(records)
}

// ---------------------------------------------------------------------------------------------
// A later atc: what it concludes.

/// What an earlier session is, for a later atc.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::debugger) enum Earlier {
    /// Its owner holds it.
    Owned,
    /// Something of it is known to run, or to be ending right now. Another look, a moment later,
    /// can tell more.
    Working(String),
    /// Nothing of it runs any more, and it may be removed.
    Stopped(Stop),
    /// Nothing proves that its processes have ended. It stays as it is.
    Unconfirmed { detail: String, recovery: Recovery },
}

/// That nothing of a session runs any more, and why. Only this module makes one, and a removal
/// takes it.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::debugger) struct Stop {
    session: SessionId,
    why: Why,
}

impl Stop {
    pub(in crate::debugger) fn why(&self) -> Why {
        self.why
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::debugger) enum Why {
    /// No start was ever permitted in it.
    NothingStarted,
    /// Its owner proved the end of every job that it permitted (`reclaimed.json`).
    Proved,
    /// The host of each job that was permitted proved its end, and recorded that once its owner
    /// was gone.
    ByHosts,
    /// It was made before Windows was started again, and nothing contradicts that its processes
    /// ended with that. Not used yet: see [`REMOVES_AFTER_RESTART`].
    AfterRestart,
}

/// What can settle a session that is not confirmed to have ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::debugger) enum Recovery {
    /// Starting Windows again: the first start after that removes it, once nothing contradicts
    /// that (7.1). Not before a real restart was tried ([`REMOVES_AFTER_RESTART`]); until then,
    /// nothing tells the user to restart.
    Restart,
    /// What the detail names has to be resolved first. atc neither removes it nor tells to.
    Resolve,
    /// Another version made it, or its record cannot be read: atc leaves it as it is, and does not
    /// tell to remove it either, whatever the start of Windows (decision 5).
    Kept,
}

/// What the atc that looks knows of itself.
#[derive(Debug)]
pub(in crate::debugger) struct Now {
    /// The start of Windows (`boot_session`).
    pub(in crate::debugger) boot: String,
    /// Its own account, for the Windows session that it runs in.
    pub(in crate::debugger) account: io::Result<Account>,
}

/// What the session `session` of `store` is, for the atc that runs now. The caller holds the store
/// lock. This looks at no process, and opens a job of the session only to find out that it does not
/// exist after Windows was started again, and closes it at once.
pub(in crate::debugger) fn examine(store: &Store, session: &SessionId) -> Earlier {
    let boot = match boot_session() {
        Ok(boot) => boot,
        Err(error) => {
            return Earlier::Unconfirmed {
                detail: format!("the start of Windows cannot be told: {error}"),
                recovery: Recovery::Resolve,
            };
        }
    };
    let now = Now {
        boot,
        account: Account::current(),
    };
    match Records::read(&store.sessions, session) {
        Ok(records) => judge(&records, &now, &Job::exists, REMOVES_AFTER_RESTART),
        Err(detail) => kept(detail),
    }
}

fn kept(detail: impl Into<String>) -> Earlier {
    Earlier::Unconfirmed {
        detail: detail.into(),
        recovery: Recovery::Kept,
    }
}

/// What an earlier session is (DBG1_WC3_DESIGN.md 6.1 and 7.1). `exists` tells whether a job has a
/// name. `removes_after_restart` is [`REMOVES_AFTER_RESTART`] but for tests.
pub(in crate::debugger) fn judge(
    records: &Records,
    now: &Now,
    exists: &dyn Fn(&str) -> io::Result<bool>,
    removes_after_restart: bool,
) -> Earlier {
    let record = match &records.record {
        Ok(record) => record,
        Err(_) if records.owner == LockState::Held => return Earlier::Owned,
        // Whatever the start of Windows: a record that cannot be read says nothing about it.
        Err(detail) => return kept(detail.clone()),
    };
    if record.record.session != records.session {
        return kept("its record belongs to another session");
    }
    let same_start = record.record.boot == now.boot;
    if records.owner == LockState::Held {
        if same_start {
            return Earlier::Owned;
        }
        return Earlier::Unconfirmed {
            detail: format!(
                "a process of this start of Windows holds {}, but the session was made before \
                 Windows was started again",
                SessionDir::OWNER_LOCK
            ),
            recovery: Recovery::Resolve,
        };
    }
    let stop = |why| {
        Earlier::Stopped(Stop {
            session: records.session.clone(),
            why,
        })
    };
    match by_records(records, record) {
        Judged::Stopped(why) => stop(why),
        Judged::Working(detail) if same_start => Earlier::Working(detail),
        Judged::Unconfirmed(detail) if same_start => Earlier::Unconfirmed {
            detail,
            recovery: Recovery::Restart,
        },
        // Nothing of an earlier start of Windows can be working: what holds a lock contradicts it.
        Judged::Working(detail) | Judged::Unconfirmed(detail) => {
            match restarted(records, record, now, exists) {
                Err(contradiction) => Earlier::Unconfirmed {
                    detail: format!("{detail}; {contradiction}"),
                    recovery: Recovery::Resolve,
                },
                Ok(()) if removes_after_restart => stop(Why::AfterRestart),
                Ok(()) => Earlier::Unconfirmed {
                    detail: format!(
                        "{detail}. It was made before Windows was started again, and nothing \
                         contradicts that its processes ended with that, but atc does not remove \
                         it for that reason yet"
                    ),
                    recovery: Recovery::Restart,
                },
            }
        }
    }
}

/// What the records say by themselves (6.1, rows 2 to 9).
enum Judged {
    Stopped(Why),
    Working(String),
    Unconfirmed(String),
}

fn by_records(records: &Records, record: &SessionAccount) -> Judged {
    use Judged::{Unconfirmed, Working};

    match &records.lost {
        Found::Missing => {}
        Found::Present(lost) => {
            return Unconfirmed(format!(
                "records of it disappeared while it ran: {}",
                lost.detail
            ));
        }
        Found::Unreadable(error) => {
            return Unconfirmed(format!(
                "records of it disappeared while it ran ({LOST} cannot be read: {error})"
            ));
        }
    }
    let locks = [
        (SessionDir::FILES_LOCK, &records.files, true),
        (SessionDir::OWNER_LOCK, &records.owner, true),
        (SessionDir::BUILD_LOCK, &records.build, false),
    ];
    for (name, state, is_always_there) in locks {
        match state {
            LockState::Free => {}
            LockState::Missing if !is_always_there => {}
            LockState::Missing => return Unconfirmed(format!("its {name} is missing")),
            LockState::Held if name == SessionDir::BUILD_LOCK => {
                return Working("its build has not finished".into());
            }
            LockState::Held => return Working("its atc process has not finished".into()),
            LockState::Unknown(error) => {
                return Unconfirmed(format!("its {name} cannot be looked at: {error}"));
            }
        }
    }
    let adapters = match &records.adapters {
        Ok(adapters) => adapters,
        Err(error) => return Unconfirmed(format!("its adapters cannot be read: {error}")),
    };
    for (number, adapter) in adapters {
        match &adapter.lock {
            LockState::Held => {
                return Working(format!("the host of its adapter {number} has not finished"));
            }
            LockState::Unknown(error) => {
                return Unconfirmed(format!(
                    "the lock of its adapter {number} cannot be looked at: {error}"
                ));
            }
            LockState::Free | LockState::Missing => {}
        }
    }
    let granted = match permissions(record, adapters, &records.readies, &records.requests) {
        Ok(granted) => granted,
        Err(reason) => return Unconfirmed(reason),
    };
    match &records.reclaimed {
        Found::Present(reclaimed) => {
            return match reclaimed.fits(record, &granted) {
                Ok(()) => Judged::Stopped(Why::Proved),
                Err(reason) => {
                    Unconfirmed(format!("its {RECLAIMED} does not prove its end: {reason}"))
                }
            };
        }
        Found::Unreadable(error) => {
            return Unconfirmed(format!("its {RECLAIMED} cannot be read: {error}"));
        }
        Found::Missing => {}
    }
    let mut reasons = Vec::new();
    for (adapter, permitted) in &granted {
        if let Err(reason) = host_proved(record, *adapter, &adapters[&adapter.0], permitted) {
            reasons.push(format!("adapter {adapter}: {reason}"));
        }
    }
    if !reasons.is_empty() {
        return Unconfirmed(reasons.join("; "));
    }
    Judged::Stopped(if granted.is_empty() {
        Why::NothingStarted
    } else {
        Why::ByHosts
    })
}

/// A start that the owner permitted.
#[derive(Debug)]
struct Granted {
    generation: ExecutionGeneration,
    /// The name of the job, if the permission was one of a job.
    job: Option<String>,
    /// The nonce of the `started` of the adapter.
    nonce: Nonce,
}

/// The starts that were permitted, by adapter, once every record can be read and no record
/// contradicts another one (19.6). Every adapter with a permission registered, and none that gave
/// its number up; a result and a process are recorded only by an adapter that registered, and a
/// process only after a permission. Each adapter is permitted one start.
fn permissions(
    record: &SessionAccount,
    adapters: &BTreeMap<u32, AdapterRecords>,
    readies: &Result<Vec<(u32, Ready)>, String>,
    requests: &Result<Vec<(u32, GenerationRequest)>, String>,
) -> Result<BTreeMap<AdapterInstanceId, Granted>, String> {
    let session = &record.record.session;
    for (&number, adapter) in adapters {
        let kinds = [
            ("started", adapter.started.unreadable()),
            ("skipped", adapter.skipped.unreadable()),
            ("result", adapter.result.unreadable()),
            ("process", adapter.process.unreadable()),
        ];
        for (kind, error) in kinds {
            if let Some(error) = error {
                return Err(format!(
                    "{} cannot be read: {error}",
                    numbered(number, kind)
                ));
            }
        }
        if adapter.lock == LockState::Missing {
            return Err(format!(
                "its adapter {number} has records, but no lock file"
            ));
        }
        let registered = adapter.started.is_there();
        if registered && adapter.skipped.is_there() {
            return Err(format!(
                "its adapter {number} was given up although it had registered"
            ));
        }
        if !registered && (adapter.result.is_there() || adapter.process.is_there()) {
            return Err(format!(
                "its adapter {number} has a result or a process, but never registered"
            ));
        }
        let names_other = match (&adapter.started, &adapter.skipped) {
            (Found::Present(started), _) => started.started.adapter.0 != number,
            (_, Found::Present(skipped)) => skipped.adapter.0 != number,
            _ => false,
        };
        if names_other {
            return Err(format!(
                "a record of its adapter {number} names another adapter"
            ));
        }
    }
    // The nonce of an adapter that registered and was not given up.
    let registered = |adapter: AdapterInstanceId| match adapters.get(&adapter.0) {
        Some(AdapterRecords {
            started: Found::Present(started),
            skipped: Found::Missing,
            ..
        }) => Some(&started.started.nonce),
        _ => None,
    };
    let requests = requests
        .as_ref()
        .map_err(|error| format!("its requests cannot be read: {error}"))?;
    for (number, request) in requests {
        if request.session != *session
            || request.generation.0 != *number
            || registered(request.adapter) != Some(&request.adapter_nonce)
        {
            return Err(format!(
                "its request {number} is not one of an adapter that registered"
            ));
        }
    }
    let readies = readies
        .as_ref()
        .map_err(|error| format!("its answers cannot be read: {error}"))?;
    let mut granted = BTreeMap::new();
    for (number, ready) in readies {
        if !ready.answer.permits() {
            continue;
        }
        let Some(nonce) = registered(ready.adapter) else {
            return Err(format!(
                "generation {number} was permitted to adapter {}, which never registered",
                ready.adapter
            ));
        };
        if ready.session != *session || ready.generation.0 != *number {
            return Err(format!("its answer {number} belongs to another request"));
        }
        let job = match &ready.answer {
            ReadyAnswer::Launch {
                grant: Grant::Job { job },
            } => Some(job.clone()),
            _ => None,
        };
        let permitted = Granted {
            generation: ready.generation,
            job,
            nonce: nonce.clone(),
        };
        if granted.insert(ready.adapter, permitted).is_some() {
            return Err(format!(
                "its adapter {} was permitted more than one start",
                ready.adapter
            ));
        }
    }
    for (&number, adapter) in adapters {
        if adapter.process.is_there() && !granted.contains_key(&AdapterInstanceId(number)) {
            return Err(format!(
                "its adapter {number} recorded a process without a permission"
            ));
        }
    }
    Ok(granted)
}

/// Whether the result of the host of `adapter` proves the end of its job, now that its owner is
/// gone (N-1 and N-4 of DBG1_WC3B2_REVIEW_R1.md, DBG1_WC3_DESIGN.md 19.9). It must be complete and
/// readable; be about this session, adapter, registration, generation, job, and start of Windows;
/// have been made with the account of the session, in the ordinary configuration that has been
/// verified; and say that a proof of the host's own ledger was made. That the proof came in time
/// is not asked: nothing with a deadline rests on this (N-2).
fn host_proved(
    record: &SessionAccount,
    adapter: AdapterInstanceId,
    records: &AdapterRecords,
    permitted: &Granted,
) -> Result<(), String> {
    let result = match &records.result {
        Found::Present(result) => result,
        Found::Missing => return Err("its host left no result".into()),
        Found::Unreadable(error) => return Err(format!("its result cannot be read: {error}")),
    };
    let Found::Present(started) = &records.started else {
        return Err("it never registered".into());
    };
    let session = &record.record.session;
    let job = job_name(session, adapter);
    let differs = [
        (result.session != *session, "session"),
        (result.adapter != adapter, "adapter"),
        (result.result.nonce != started.started.nonce, "registration"),
        (
            result.generation != Some(permitted.generation),
            "generation",
        ),
        (
            result.job.as_deref() != Some(job.as_str())
                || permitted.job.as_deref() != Some(job.as_str()),
            "job",
        ),
        (result.boot != record.record.boot, "start of Windows"),
        (
            result.account != record.account || started.account != record.account,
            "account",
        ),
    ]
    .into_iter()
    .filter_map(|(differs, what)| differs.then_some(what))
    .collect::<Vec<_>>();
    if !differs.is_empty() {
        return Err(format!(
            "its result is about another {}",
            differs.join(", ")
        ));
    }
    match record.account.support() {
        Ok(Support::Standard) => {}
        Ok(Support::Elevated) => {
            return Err("it ran elevated, which has not been verified".into());
        }
        Err(reason) => return Err(format!("it runs {reason}")),
    }
    let left = &result.result.left;
    match &result.proof {
        _ if !left.reclaimed => Err(format!(
            "its host did not prove the end: {}",
            describe(&left.running, &left.unclear)
        )),
        None => Err("its result says that the end was proved, but not how".into()),
        Some(proof) if proof.support != Support::Standard => {
            Err("its host proved the end in a configuration that has not been verified".into())
        }
        Some(_) if !left.running.is_empty() || !left.unclear.is_empty() => {
            Err("its result says that the end was proved, and that it was not".into())
        }
        Some(_) => Ok(()),
    }
}

/// What has to hold once Windows was started again since the session was made (7.1): nothing of the
/// session is held, every record that is there can be read, this process runs in the Windows session
/// that the jobs of the session were made in, and no job has a name of the session, for any number
/// that an adapter could have had. A lock that cannot be looked at, a record that cannot be read, and
/// a name that may not be opened are not taken for "nothing contradicts it".
fn restarted(
    records: &Records,
    record: &SessionAccount,
    now: &Now,
    exists: &dyn Fn(&str) -> io::Result<bool>,
) -> Result<(), String> {
    let adapters = records
        .adapters
        .as_ref()
        .map_err(|error| format!("its adapters cannot be read: {error}"))?;
    let mut locks = vec![
        (SessionDir::OWNER_LOCK.to_owned(), &records.owner),
        (SessionDir::FILES_LOCK.to_owned(), &records.files),
        (SessionDir::BUILD_LOCK.to_owned(), &records.build),
    ];
    for (number, adapter) in adapters {
        locks.push((
            bridge::adapter_lock(AdapterInstanceId(*number)),
            &adapter.lock,
        ));
    }
    for (name, state) in locks {
        match state {
            LockState::Free | LockState::Missing => {}
            LockState::Held => {
                return Err(format!(
                    "a process of this start of Windows holds its {name}"
                ));
            }
            LockState::Unknown(error) => {
                return Err(format!("its {name} cannot be looked at: {error}"));
            }
        }
    }
    let mut unreadable = vec![
        (LOST.to_owned(), records.lost.unreadable()),
        (RECLAIMED.to_owned(), records.reclaimed.unreadable()),
    ];
    for (number, adapter) in adapters {
        unreadable.extend([
            (numbered(*number, "started"), adapter.started.unreadable()),
            (numbered(*number, "skipped"), adapter.skipped.unreadable()),
            (numbered(*number, "result"), adapter.result.unreadable()),
            (numbered(*number, "process"), adapter.process.unreadable()),
        ]);
    }
    if let Some((name, Some(error))) = unreadable.into_iter().find(|(_, error)| error.is_some()) {
        return Err(format!("its {name} cannot be read: {error}"));
    }
    for (what, read) in [
        ("answers", records.readies.as_ref().err()),
        ("requests", records.requests.as_ref().err()),
    ] {
        if let Some(error) = read {
            return Err(format!("its {what} cannot be read: {error}"));
        }
    }
    // A name in `Local\` is known only in the Windows session that made it.
    let own = now
        .account
        .as_ref()
        .map_err(|error| format!("the rights of this process cannot be read: {error}"))?;
    let made_in = record.account.windows_session();
    if own.windows_session() != made_in {
        return Err(format!(
            "it was made in Windows session {made_in}, and this atc runs in session {}, where its \
             jobs cannot be looked up",
            own.windows_session()
        ));
    }
    for number in 1..=host::NUMBERS {
        let name = job_name(&records.session, AdapterInstanceId(number));
        match exists(&name) {
            Ok(false) => {}
            Ok(true) => return Err(format!("a job of it exists: {name}")),
            Err(error) => {
                return Err(format!(
                    "whether its job {name} exists cannot be told: {error}"
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Removal.

/// Removes the session of its owner, which proved that nothing of it runs and published that
/// ([`Reclaimed::publish`] made `stop`), in the order of DBG1_WC3_DESIGN.md 10.1: every handle of
/// the session that would keep it from moving is closed first (`directory`; a ledger holds
/// processes, not files), then the store lock is taken (at most 5 s), then the owner's own `locks`
/// are released, and then the session is moved away and erased, both within 2 s, which is shorter
/// than others wait for the store lock. Whether it succeeds changes nothing about what was proved.
///
/// `directory` and every lock in `locks` must be those of the session of `stop`, in `store`, or
/// nothing is removed (O-3 of DBG1_WC3B3_REVIEW_R1.md): a proof of one session and the files or
/// the locks of another one are never combined. The locks are released all the same; whatever
/// looks at a session later goes by its records, not by who held it.
pub(in crate::debugger) fn remove_owned(
    store: &Store,
    stop: Stop,
    directory: SessionDir,
    locks: Vec<FileLock>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), Unremoved> {
    let in_store = directory.root.path().parent() == Some(store.sessions.path());
    let held_there = locks
        .iter()
        .all(|lock| lock.path().parent() == Some(directory.root.path()));
    if !in_store || !is_of(&directory, &stop.session) || !held_there {
        return Err(Unremoved::Stayed(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the files and the locks to remove are not those of the session that was proved to \
             have ended",
        )));
    }
    drop(directory);
    let store_lock = FileLock::wait(&store.root.file(Store::LOCK), STORE_LIMIT, is_cancelled)
        .map_err(Unremoved::Stayed)?;
    drop(locks);
    let removed = remove(store, &stop);
    drop(store_lock);
    removed
}

/// Removes an earlier session that [`examine`] found stopped. The caller holds the store lock.
pub(in crate::debugger) fn remove_earlier(store: &Store, stop: Stop) -> Result<(), Unremoved> {
    remove(store, &stop)
}

/// Whether `directory` is the one of `session`.
fn is_of(directory: &SessionDir, session: &SessionId) -> bool {
    directory.root.path().file_name() == Some(std::ffi::OsStr::new(session.as_str()))
}

fn remove(store: &Store, stop: &Stop) -> Result<(), Unremoved> {
    let session = &stop.session;
    store
        .requests
        .remove_file(&format!("{session}.json"))
        .map_err(Unremoved::Stayed)?;
    store.discard_session(session.as_str())
}

#[cfg(test)]
mod tests;
