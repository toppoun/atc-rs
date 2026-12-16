//! One job object per adapter. Everything that the adapter starts is in it, and it ends when the
//! last handle to it is closed. Its owner makes it and keeps a handle, and the host of the adapter
//! opens it by name, starts the adapter in it, and keeps one too. Nothing in the job gets one:
//! otherwise it would not end with those two.
//!
//! **None of these shows that the processes have ended:** that `TerminateJobObject` succeeded, that
//! the job counts no active process, that its list is empty, or that its name is gone. All of them
//! come first. [`Job::end`] looks at the processes themselves.

use std::collections::HashMap;
use std::io;
use std::os::windows::io::{
    AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle,
};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, SetLastError,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, OpenJobObjectW, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemServices::{
    JOB_OBJECT_ASSIGN_PROCESS, JOB_OBJECT_QUERY, JOB_OBJECT_SET_ATTRIBUTES, JOB_OBJECT_TERMINATE,
};
use windows_sys::Win32::System::Threading::{
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
};

use super::access;
use super::process::{self, Process};
use crate::debugger::bridge::ProcessId;
use crate::debugger::types::{AdapterInstanceId, SessionId};

/// How long the end of a job may take. After that it is not confirmed.
pub(in crate::debugger) const END_LIMIT: Duration = Duration::from_secs(10);

/// The pause before another look that a process outside the job made necessary.
const RETRY: Duration = Duration::from_millis(20);

/// What the host of an adapter does with a job that it opened.
const HOST_ACCESS: u32 =
    JOB_OBJECT_ASSIGN_PROCESS | JOB_OBJECT_SET_ATTRIBUTES | JOB_OBJECT_QUERY | JOB_OBJECT_TERMINATE;

/// The name of the job of one adapter. It is only known in the logon session of its maker.
pub(in crate::debugger) fn job_name(session: &SessionId, adapter: AdapterInstanceId) -> String {
    format!(r"Local\atc-debugger-{session}-{adapter}")
}

/// Dropping the last handle ends everything in the job, but does not wait for it.
#[derive(Debug)]
pub(in crate::debugger) struct Job {
    handle: OwnedHandle,
    origin: Origin,
}

/// How this process got its handle to a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Origin {
    /// It made the job, under a name that nothing had.
    Made,
    /// It opened a job that another process made.
    Opened,
}

/// What [`Job::end`] found out.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub(in crate::debugger) enum Ending {
    /// No process of the job runs any more, and the system lets no other one join it, within what
    /// [`Job::end`] can tell. That is no proof: a member that may not be looked at and had been told
    /// to end before is overlooked. Only a proof of the ledger (`ledger::Proof`) says that all of
    /// them have ended.
    Confirmed,
    /// Nothing may be concluded from this, not even if nothing is known to run.
    Unconfirmed {
        /// Processes of the job that still ran at the end of the limit.
        running: Vec<ProcessId>,
        /// What else could not be found out.
        unclear: Vec<String>,
    },
}

/// What one look at the processes of this system found.
struct Look {
    /// Processes of the job that were not known to have ended before.
    members: Vec<Process>,
    /// A listed process was gone before it could be asked. It may have been one of the job.
    vanished: bool,
    /// Processes that may be members, but that cannot be waited for: their numbers, and why.
    unknown: Vec<(i32, String)>,
}

/// What can be told about a process that may not be opened to look at it and to wait for it.
#[derive(Debug, PartialEq, Eq)]
enum Restricted {
    /// It may be looked at, and it is not a member.
    Outside,
    /// It may be a member, for this reason.
    Unknown(String),
    /// Beyond what the end confirms: neither its membership nor its owner can be known, or it
    /// belongs to another account. See [`Job::end`].
    Beyond,
    Gone,
}

impl Job {
    /// Makes a job that only the current user can open. Fails if anything has this name, also
    /// another job: it would have limits and processes that nobody here knows.
    pub(in crate::debugger) fn create(name: &str) -> io::Result<Self> {
        let descriptor = access::only_this_user()?;
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.as_ptr().cast_mut().cast(),
            bInheritHandle: 0,
        };
        let name = wide(name);
        // SAFETY: valid inputs that live during the call. The error is read right after it.
        let (handle, error) = unsafe {
            SetLastError(0);
            let handle = CreateJobObjectW(&security, name.as_ptr());
            (handle, io::Error::last_os_error())
        };
        if handle.is_null() {
            return Err(error);
        }
        // SAFETY: a successful call returns an owned handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // The call also succeeds for a job that exists already.
        if error.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
            return Err(error);
        }
        let job = Self {
            handle,
            origin: Origin::Made,
        };
        job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
        Ok(job)
    }

    /// Opens the job that its owner made. `None` if nobody has a handle to it any more, which says
    /// nothing about the processes that were in it.
    pub(in crate::debugger) fn open(name: &str) -> io::Result<Option<Self>> {
        // SAFETY: plain system call with a valid name.
        let handle = unsafe { OpenJobObjectW(HOST_ACCESS, 0, wide(name).as_ptr()) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(code) if code == ERROR_FILE_NOT_FOUND as i32 => Ok(None),
                _ => Err(error),
            };
        }
        // SAFETY: a successful call returns an owned handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Ok(Some(Self {
            handle,
            origin: Origin::Opened,
        }))
    }

    /// Whether a job has `name`, for a later atc that must not keep one alive (DBG1_WC3_DESIGN.md
    /// 6.4): the handle is closed at once. `Ok(false)` only if nothing has the name in the namespace
    /// of this process. A name that exists but may not be opened, or that another kind of object
    /// has, is an error, never a job that does not exist.
    pub(in crate::debugger) fn exists(name: &str) -> io::Result<bool> {
        // SAFETY: plain system call with a valid name.
        let handle = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, wide(name).as_ptr()) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(code) if code == ERROR_FILE_NOT_FOUND as i32 => Ok(false),
                _ => Err(error),
            };
        }
        // SAFETY: a successful call returns an owned handle, which is closed here.
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        Ok(true)
    }

    #[cfg(test)]
    pub(super) fn from_handle(handle: OwnedHandle) -> Self {
        Self {
            handle,
            origin: Origin::Opened,
        }
    }

    pub(super) fn handle(&self) -> BorrowedHandle<'_> {
        self.handle.as_handle()
    }

    pub(super) fn origin(&self) -> Origin {
        self.origin
    }

    /// Lets the system report to `port` what happens to the job, under `key`. A job takes one port
    /// in its life, and only what happens afterwards is reported.
    pub(super) fn report_to(&self, port: BorrowedHandle<'_>, key: usize) -> io::Result<()> {
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: std::ptr::without_provenance_mut(key),
            CompletionPort: port.as_raw_handle(),
        };
        // SAFETY: open handles and an initialized structure of the stated size.
        let set = unsafe {
            SetInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&raw const association).cast(),
                size_of_val(&association) as u32,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// How many processes ever joined the job, also those that have ended. Starts that the closed
    /// job refused were not counted on the systems that were measured (DBG1_WC3_MEASUREMENTS.md 2.2).
    pub(super) fn total_processes(&self) -> io::Result<u32> {
        let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: an open handle and a valid output of the stated size.
        let asked = unsafe {
            QueryInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut counts).cast(),
                size_of_val(&counts) as u32,
                std::ptr::null_mut(),
            )
        };
        if asked == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(counts.TotalProcesses)
    }

    /// Whether the job is still closed the way [`Job::end`] closes it.
    pub(super) fn is_closed(&self) -> io::Result<bool> {
        let basic = self.limits()?.BasicLimitInformation;
        Ok(
            basic.LimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0
                && basic.ActiveProcessLimit == 0,
        )
    }

    /// Whether the job has exactly the limits that [`Job::create`] gives it: it ends everything
    /// with its last handle, no process may leave it, and it has not been closed yet.
    pub(super) fn is_as_made(&self) -> io::Result<bool> {
        Ok(self.limits()?.BasicLimitInformation.LimitFlags == JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    fn limits(&self) -> io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: an open handle and a valid output of the stated size.
        let asked = unsafe {
            QueryInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                size_of_val(&limits) as u32,
                std::ptr::null_mut(),
            )
        };
        if asked == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(limits)
    }

    /// Tells the recorded process to end with exit code 1, if it is still that one (number and
    /// start time) and a member of this job; nothing else in the job. Whether the system took that
    /// order. That proves nothing about its end: only the ledger does (`ledger::Proof`).
    pub(in crate::debugger) fn end_member(&self, id: ProcessId) -> io::Result<bool> {
        let access = PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let Some(handle) = process::open(id.pid, access)? else {
            return Ok(false);
        };
        let found = Process::from_handle(handle)?;
        if found.id() != id || !self.contains(&found)? {
            return Ok(false);
        }
        // SAFETY: an open handle with the right to end the process.
        Ok(unsafe { TerminateProcess(found.handle().as_raw_handle(), 1) } != 0)
    }

    /// Whether the process is or was in this job. A process never leaves one.
    pub(in crate::debugger) fn contains(&self, process: &Process) -> io::Result<bool> {
        self.contains_handle(process.handle())
    }

    /// The same for a handle that may look at the process.
    fn contains_handle(&self, process: BorrowedHandle<'_>) -> io::Result<bool> {
        let mut is_member = 0;
        // SAFETY: open handles and a valid output.
        let asked = unsafe {
            IsProcessInJob(
                process.as_raw_handle(),
                self.handle.as_raw_handle(),
                &mut is_member,
            )
        };
        if asked == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(is_member != 0)
    }

    /// Ends every process of the job, and finds out whether all of them have ended. From then on the
    /// job is of no use: nothing can be started in it.
    ///
    /// `nobody_starts` tells whether every other process that has a handle to the job has stopped to
    /// start processes in it: the host has released its lock, and this process starts none itself.
    /// As long as that is not so, or not known, nothing is confirmed.
    ///
    /// Why nothing is overlooked:
    ///
    /// 1. First the job is closed: the system refuses everything that would join it. So all that
    ///    ever runs in it has joined by now, or is just being made by a process that has not ended.
    /// 2. Then its members are listed and told to end. One that cannot be looked at makes the result
    ///    unclear, whatever comes after. Those that had been told to end before, for example by a
    ///    host that is gone, are not in this list, which is why the next step is needed.
    /// 3. Every member that is found is held until it has ended. Until then it can be in the middle
    ///    of making another one, which a look can miss. Afterwards that one is in the system's list.
    /// 4. The last look must find no member that was not known to have ended **before** it began.
    ///    Finding none that still runs is not enough: one that has ended since the list was made may
    ///    have started another one that is not in it.
    /// 5. A process that vanished before it could be asked may have been such a member. One more
    ///    look finds what it left. That look may have such processes again, because since 1. nothing
    ///    new can have come from them.
    ///
    /// A process that this user may not open to wait for it is a member that makes the result
    /// unclear, if it is known to be one (step 2, or the job says so). In a look, one that may be
    /// looked at but not waited for is asked whether it is a member. One that may not even be looked
    /// at is asked for its owner: if that is the user or the default owner of this process, it may
    /// be a member that was told to end before, so it makes the result unclear as well. That is
    /// remembered until the end of this call; no later look can settle it, since nothing tells that
    /// process from another one that gets its number.
    ///
    /// A member whose owner this user cannot read, or that belongs to another account, is still
    /// overlooked if it had been told to end before. That is one with higher rights than this
    /// process, which also comes about if the editor runs as an administrator and atc does not, one
    /// whose owner was changed, one whose list takes the rights of its owner away (`OWNER RIGHTS`),
    /// and one of another account.
    pub(in crate::debugger) fn end(
        &self,
        nobody_starts: &dyn Fn() -> io::Result<bool>,
        limit: Duration,
    ) -> Ending {
        self.end_by(nobody_starts, limit, &process::numbers)
    }

    /// `numbers` lists the processes of this system.
    fn end_by(
        &self,
        nobody_starts: &dyn Fn() -> io::Result<bool>,
        limit: Duration,
        numbers: &dyn Fn() -> io::Result<Vec<i32>>,
    ) -> Ending {
        let started = Instant::now();
        let left = || limit.saturating_sub(started.elapsed());
        // What no later look can settle.
        let mut unclear = Vec::new();
        let mut members = Vec::new();
        let owners = access::own_accounts().unwrap_or_else(|error| {
            unclear.push(format!("the account of this process is not known: {error}"));
            Vec::new()
        });
        let closed = self.close();
        let listed = self.hold_members(&mut members, &mut unclear);
        let told = self.terminate();
        for (what, result) in [("closed", closed), ("looked at", listed), ("ended", told)] {
            if let Err(error) = result {
                unclear.push(format!(
                    "the job of the debug adapter cannot be {what}: {error}"
                ));
            }
        }

        // Holding them keeps their numbers from being used again.
        let mut ended = HashMap::new();
        let mut had_none = false;
        loop {
            let mut running = Vec::new();
            for process in std::mem::take(&mut members) {
                let id = process.id();
                match process.wait(left()) {
                    Ok(true) => {}
                    Ok(false) => running.push(id),
                    Err(error) => unclear.push(format!(
                        "process {} of the debug adapter cannot be waited for: {error}",
                        id.pid
                    )),
                }
                ended.insert(id.pid, process);
            }
            if !running.is_empty() {
                return Ending::Unconfirmed { running, unclear };
            }

            // Asked before the look, which then also finds what had been started until now.
            let is_settled = nobody_starts();
            let look = numbers().and_then(|numbers| self.look(&numbers, &ended, &owners));
            // Why this was not the last look, and how long to wait for the next one.
            let (problem, pause) = match (is_settled, look) {
                (Ok(true), Ok(mut look)) => {
                    remember(&mut unclear, &mut look.unknown);
                    let has_none = look.members.is_empty();
                    if has_none && (had_none || !look.vanished) {
                        break;
                    }
                    had_none = has_none;
                    members = look.members;
                    (
                        "there was no time for another look".to_owned(),
                        Duration::ZERO,
                    )
                }
                (is_settled, Ok(mut look)) => {
                    remember(&mut unclear, &mut look.unknown);
                    had_none = false;
                    members = look.members;
                    let problem = match is_settled {
                        Ok(_) => "its host may still start processes".to_owned(),
                        Err(error) => format!("its host cannot be looked at: {error}"),
                    };
                    (problem, RETRY)
                }
                (_, Err(error)) => {
                    had_none = false;
                    (format!("the processes cannot be looked at: {error}"), RETRY)
                }
            };
            if !members.is_empty() || !unclear.is_empty() {
                // They joined too late for the list above, or had been told to end before.
                let _ = self.terminate();
            }
            if left().is_zero() {
                unclear.push(format!("the debug adapter may still run: {problem}"));
                members.retain(|member| !matches!(member.has_ended(), Ok(true)));
                return Ending::Unconfirmed {
                    running: members.iter().map(Process::id).collect(),
                    unclear,
                };
            }
            std::thread::sleep(left().min(pause));
        }
        if unclear.is_empty() {
            Ending::Confirmed
        } else {
            Ending::Unconfirmed {
                running: Vec::new(),
                unclear,
            }
        }
    }

    /// Looks at the processes with these numbers, except those in `ended`. `owners` are the accounts
    /// of this process. Most of the system may not be opened; see [`Job::restricted`]. Any other
    /// failure is one of the look.
    fn look(
        &self,
        numbers: &[i32],
        ended: &HashMap<i32, Process>,
        owners: &[Vec<u8>],
    ) -> io::Result<Look> {
        let mut look = Look {
            members: Vec::new(),
            vanished: false,
            unknown: Vec::new(),
        };
        for &number in numbers.iter().filter(|number| !ended.contains_key(number)) {
            match Process::with_number(number) {
                Ok(Some(process)) => {
                    if self.contains(&process)? {
                        look.members.push(process);
                    }
                }
                Ok(None) => look.vanished = true,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    match self.restricted(number, owners)? {
                        Restricted::Outside | Restricted::Beyond => {}
                        Restricted::Unknown(reason) => look.unknown.push((number, reason)),
                        Restricted::Gone => look.vanished = true,
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(look)
    }

    /// What can be told about the process `number`, which may not be opened to wait for it.
    fn restricted(&self, number: i32, owners: &[Vec<u8>]) -> io::Result<Restricted> {
        let denied = |error: &io::Error| error.kind() == io::ErrorKind::PermissionDenied;
        // Some processes may be looked at, but not waited for.
        match process::open(number, PROCESS_QUERY_LIMITED_INFORMATION) {
            Ok(None) => return Ok(Restricted::Gone),
            Ok(Some(handle)) => {
                // The lowest two bits of the number are ignored, and the list has none.
                if process::number_of(handle.as_handle())? != number {
                    return Ok(Restricted::Gone);
                }
                return Ok(if self.contains_handle(handle.as_handle())? {
                    Restricted::Unknown("it is in the job, but it cannot be waited for".into())
                } else {
                    Restricted::Outside
                });
            }
            Err(error) if denied(&error) => {}
            Err(error) => return Err(error),
        }
        // Its owner may read who that is, unless somebody took that right away.
        match process::open(number, READ_CONTROL) {
            Ok(None) => Ok(Restricted::Gone),
            Ok(Some(handle)) => Ok(if owners.contains(&access::owner(handle.as_handle())?) {
                Restricted::Unknown(
                    "it belongs to this user, but it may not be looked at, so it may be one that \
                     was told to end"
                        .into(),
                )
            } else {
                Restricted::Beyond
            }),
            Err(error) if denied(&error) => Ok(Restricted::Beyond),
            Err(error) => Err(error),
        }
    }

    /// From now on the system refuses every process that would join the job, whoever starts it:
    /// a member, also one in a job inside this one, or somebody with a handle.
    pub(super) fn close(&self) -> io::Result<()> {
        // With this flag, the number of active processes that the job may have is the one in the
        // same structure, which is 0. Those that are in it stay.
        self.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS)
    }

    fn set_limits(&self, flags: u32) -> io::Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: an open handle and an initialized structure of the stated size.
        let set = unsafe {
            SetInformationJobObject(
                self.handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn terminate(&self) -> io::Result<()> {
        // SAFETY: plain system call on an open handle.
        if unsafe { TerminateJobObject(self.handle.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Opens the members that were not told to end yet. Says in `lost` which ones it cannot open.
    fn hold_members(&self, members: &mut Vec<Process>, lost: &mut Vec<String>) -> io::Result<()> {
        for number in self.member_numbers()? {
            let found = Process::with_number(number).and_then(|found| {
                let Some(process) = found else {
                    return Ok(());
                };
                // Otherwise the member has ended since, and its number is in use again.
                if self.contains(&process)? {
                    members.push(process);
                }
                Ok(())
            });
            if let Err(error) = found {
                lost.push(format!(
                    "process {number} of the debug adapter cannot be looked at: {error}"
                ));
            }
        }
        Ok(())
    }

    /// The numbers of the members that were not told to end yet.
    pub(super) fn member_numbers(&self) -> io::Result<Vec<i32>> {
        const HEADER: usize = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);

        let mut room = 64_usize;
        loop {
            let mut buffer = vec![0_usize; HEADER / size_of::<usize>() + room];
            // SAFETY: an open handle and an aligned buffer of the stated size.
            let asked = unsafe {
                QueryInformationJobObject(
                    self.handle.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    size_of_val(&buffer[..]) as u32,
                    std::ptr::null_mut(),
                )
            };
            let error = io::Error::last_os_error();
            // SAFETY: the zeroed buffer begins with this structure and is larger.
            let header = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
            let assigned = header.NumberOfAssignedProcesses as usize;
            let listed = header.NumberOfProcessIdsInList as usize;
            if asked != 0 && listed >= assigned {
                return buffer[HEADER / size_of::<usize>()..][..listed]
                    .iter()
                    .map(|&number| i32::try_from(number).map_err(io::Error::other))
                    .collect();
            }
            if asked == 0 && error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(error);
            }
            room = assigned.max(room) * 2;
        }
    }
}

/// Keeps what a look could not tell about a process, once for each number. Nothing that comes later
/// takes it back.
fn remember(unclear: &mut Vec<String>, unknown: &mut Vec<(i32, String)>) {
    for (number, reason) in unknown.drain(..) {
        let text = format!("process {number} may be one of the debug adapter: {reason}");
        let mark = format!("process {number} ");
        if !unclear.iter().any(|known| known.starts_with(&mark)) {
            unclear.push(text);
        }
    }
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
pub(in crate::debugger) mod tests;
