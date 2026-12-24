//! Process identities. Windows gives the number of a process to another one as soon as nobody has
//! the first one open any more, so a number alone identifies nothing. Two things do:
//!
//! - **The number with the start time**, for a process that was recorded in a file.
//! - **An open handle.** It is about one process for as long as it is held, also after that
//!   process has ended, and until then the number is not used again.
//!
//! Every question has three answers: it runs, it has ended, or that is not known. An error is the
//! last one. It must not be taken for one of the others.

use std::io;
use std::os::windows::io::{
    AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle,
};
use std::time::{Duration, Instant, SystemTime};

#[cfg(test)]
use windows_sys::Win32::Foundation::SetLastError;
use windows_sys::Win32::Foundation::{
    CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_PARAMETER,
    ERROR_NO_MORE_FILES, FILETIME, INVALID_HANDLE_VALUE, STILL_ACTIVE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessId, GetProcessTimes, INFINITE, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::core::BOOL;

use crate::debugger::bridge::ProcessId;
use crate::debugger::platform::EditorState;

/// A process that is held open. It can be looked at and waited for, but not ended.
#[derive(Debug)]
pub(in crate::debugger) struct Process {
    handle: OwnedHandle,
    id: ProcessId,
}

impl Process {
    /// Holds whatever has the number `pid` now, which can also be a process that has ended while
    /// others still have it open. `None` if nothing has it.
    pub(in crate::debugger) fn with_number(pid: i32) -> io::Result<Option<Self>> {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let Some(handle) = open(pid, access)? else {
            return Ok(None);
        };
        let found = Self::from_handle(handle).map_err(|error| failed(pid, error))?;
        // The system ignores the lowest two bits of the number that it is asked for.
        Ok(Some(found).filter(|found| found.id.pid == pid))
    }

    /// Holds the process of an open handle, which must allow to look at it and to wait for it.
    pub(super) fn from_handle(handle: OwnedHandle) -> io::Result<Self> {
        let pid = number_of(handle.as_handle())?;
        let (start_seconds, start_microseconds) = start_time(&handle).and_then(since_epoch)?;
        Ok(Self {
            handle,
            id: ProcessId {
                pid,
                start_seconds,
                start_microseconds,
            },
        })
    }

    /// Holds the recorded process. `None` if it has ended and nobody has it open any more,
    /// whether or not another process has its number now.
    pub(in crate::debugger) fn find(id: ProcessId) -> io::Result<Option<Self>> {
        Ok(Self::with_number(id.pid)?.filter(|found| found.id == id))
    }

    pub(in crate::debugger) fn id(&self) -> ProcessId {
        self.id
    }

    /// Whether it had started by `time`, by the clock of the system. A process that started later
    /// cannot be one that did something then.
    pub(in crate::debugger) fn started_by(&self, time: SystemTime) -> bool {
        is_older(self.id, time)
    }

    pub(super) fn handle(&self) -> BorrowedHandle<'_> {
        self.handle.as_handle()
    }

    /// Another handle to the same process, with the same access.
    pub(super) fn duplicate(&self) -> io::Result<Self> {
        let mut copy = std::ptr::null_mut();
        // SAFETY: the pseudo handles are always valid, the source is open, and a successful call
        // returns an owned handle.
        let handle = unsafe {
            let this = GetCurrentProcess();
            let copied = DuplicateHandle(
                this,
                self.handle.as_raw_handle(),
                this,
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            );
            if copied == 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(copy)
        };
        Ok(Self {
            handle,
            id: self.id,
        })
    }

    /// Whether both handles are to the same process object. Equal identities make that all but
    /// certain; this asks the system.
    pub(super) fn is_same_as(&self, other: &Self) -> bool {
        // SAFETY: plain system call on two open handles.
        unsafe {
            CompareObjectHandles(self.handle.as_raw_handle(), other.handle.as_raw_handle()) != 0
        }
    }

    pub(in crate::debugger) fn has_ended(&self) -> io::Result<bool> {
        self.wait(Duration::ZERO)
    }

    /// Whether it has ended or ends within `limit`.
    pub(in crate::debugger) fn wait(&self, limit: Duration) -> io::Result<bool> {
        let started = Instant::now();
        loop {
            let left = limit.saturating_sub(started.elapsed());
            // Rounded up, so that the last part of a millisecond is not spent in a busy loop.
            let milliseconds = u32::try_from(left.as_nanos().div_ceil(1_000_000))
                .unwrap_or(INFINITE)
                .min(INFINITE - 1);
            // SAFETY: plain system call on an open handle.
            match unsafe { WaitForSingleObject(self.handle.as_raw_handle(), milliseconds) } {
                WAIT_OBJECT_0 => return Ok(true),
                WAIT_TIMEOUT if left.is_zero() => return Ok(false),
                WAIT_TIMEOUT => {}
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    /// The exit code that the system recorded, or `None` while it runs.
    pub(in crate::debugger) fn exit_code(&self) -> io::Result<Option<u32>> {
        // The code alone does not tell: a program can end with the one that stands for "running".
        if !self.has_ended()? {
            return Ok(None);
        }
        self.code().map(Some)
    }

    /// The same without waiting for the end: also of a process that the system does not show as
    /// ended yet, but whose code it has. It has the code from when the process began to end, which
    /// is some milliseconds earlier, and it does not change any more (DBG1_WINDOWS_SPEC.md 2.1).
    ///
    /// `None` while it runs. A process that ends with the code that stands for "running" cannot be
    /// told from one that runs until it has ended.
    pub(in crate::debugger) fn recorded_exit_code(&self) -> io::Result<Option<u32>> {
        // Asked first: what is read after the end is the code, whatever it is.
        let has_ended = self.has_ended()?;
        let code = self.code()?;
        Ok(Some(code).filter(|&code| has_ended || code != STILL_ACTIVE as u32))
    }

    /// What the system answers now, which stands for "running" as long as it has no code.
    fn code(&self) -> io::Result<u32> {
        let mut code = 0;
        // SAFETY: plain system call on an open handle with a valid output.
        if unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}

/// Opens whatever has the number `pid` now, with `access`. `None` if nothing has it. A denied access is
/// an error of the kind `PermissionDenied`, and it is about a process that exists.
///
/// The system ignores the lowest two bits of the number. Whoever cares checks the number of what it
/// got, which needs the right to look at the process.
pub(super) fn open(pid: i32, access: u32) -> io::Result<Option<OwnedHandle>> {
    let number = u32::try_from(pid).ok().filter(|&number| number != 0);
    let number = number.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{pid} is not the number of a process"),
        )
    })?;
    // SAFETY: plain system call.
    let handle = unsafe { OpenProcess(access, 0, number) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        // The other parameters are valid, so this is about the number. Everything else, above all a
        // denied access, is about a process that exists.
        return match error.raw_os_error() {
            Some(code) if code == ERROR_INVALID_PARAMETER as i32 => Ok(None),
            _ => Err(failed(pid, error)),
        };
    }
    // SAFETY: a successful call returns an owned handle.
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(handle) }))
}

/// The number of the process of a handle that may look at it.
pub(super) fn number_of(process: BorrowedHandle<'_>) -> io::Result<i32> {
    // SAFETY: plain system call on an open handle.
    match unsafe { GetProcessId(process.as_raw_handle()) } {
        0 => Err(io::Error::last_os_error()),
        number => signed(number),
    }
}

fn failed(pid: i32, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("process {pid} cannot be looked up: {error}"),
    )
}

fn signed(number: u32) -> io::Result<i32> {
    i32::try_from(number).map_err(|_| io::Error::other(format!("process number {number}")))
}

/// The numbers of the processes of this system, without the one of the idle process. The system
/// goes through its list from the oldest to the newest process, and a new one is added at the end.
/// So whatever runs during the whole call is in it, and a process that is missing was started later
/// or had ended before.
pub(super) fn numbers() -> io::Result<Vec<i32>> {
    // SAFETY: plain system call.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call returns an owned handle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    let mut numbers = Vec::new();
    // SAFETY: an open snapshot and an initialized entry of the stated size.
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    let mut read = 1;
    while found != 0 {
        if entry.th32ProcessID != 0 {
            numbers.push(signed(entry.th32ProcessID)?);
        }
        found = next_process(&snapshot, &mut entry, read);
        read += 1;
    }
    let error = io::Error::last_os_error();
    // Anything else means that the list is not complete.
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    Ok(numbers)
}

/// Reads the entry after the first `read` ones. A test can make this fail like the system does, for
/// example when it runs out of memory, so that the rest of the code is what runs then.
fn next_process(snapshot: &OwnedHandle, entry: &mut PROCESSENTRY32W, read: usize) -> BOOL {
    #[cfg(test)]
    if let Some(code) = tests::listing_fails(read) {
        // SAFETY: plain system call.
        unsafe { SetLastError(code) };
        return 0;
    }
    let _ = read;
    // SAFETY: an open snapshot and an initialized entry of the stated size.
    unsafe { Process32NextW(snapshot.as_raw_handle(), entry) }
}

/// When the process started, in units of 100 ns since 1601. The system stores it with the
/// process, so it does not change with the clock.
fn start_time(process: &OwnedHandle) -> io::Result<u64> {
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: an open handle and four valid outputs.
    let result = unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}

/// Seconds and microseconds since 1970, rounded down. Every program that records a process has to
/// convert its start time like this: a record that differs looks like a process that has ended.
fn since_epoch(start_time: u64) -> io::Result<(u64, u64)> {
    const EPOCH: u64 = 116_444_736_000_000_000;

    let ticks = start_time
        .checked_sub(EPOCH)
        .ok_or_else(|| io::Error::other("its start time is not valid"))?;
    Ok((ticks / 10_000_000, ticks % 10_000_000 / 10))
}

/// Whether any process has this number. Only a hint: numbers are reused.
pub(in crate::debugger) fn process_number_in_use(pid: i32) -> bool {
    pid > 0
        && match Process::with_number(pid) {
            Ok(Some(process)) => !matches!(process.has_ended(), Ok(true)),
            Ok(None) => false,
            Err(_) => true,
        }
}

/// The editor that claimed a session. It is looked up once, when the claim is seen, and held from
/// then on. Later, its number could already belong to another process.
#[derive(Debug)]
pub(in crate::debugger) struct EditorProcess(Editor);

#[derive(Debug)]
enum Editor {
    Held(Process),
    /// It had ended before it could be held.
    Gone,
    Unknown(String),
}

impl EditorProcess {
    /// `pid` is what the editor registered, and `claimed` is when it wrote its claim.
    pub(in crate::debugger) fn hold(pid: i32, claimed: SystemTime) -> Self {
        Self(match Process::with_number(pid) {
            Ok(Some(process)) if is_older(process.id, claimed) => Editor::Held(process),
            // Most likely the editor is gone and another process has its number. But the clock
            // may also have been set back since the editor started, so nothing follows from it.
            Ok(Some(_)) => Editor::Unknown(format!(
                "process {pid} started after the editor had claimed the session"
            )),
            Ok(None) => Editor::Gone,
            Err(error) => Editor::Unknown(error.to_string()),
        })
    }

    /// Whether the editor has ended or ends within `limit`. An error means that this is not known.
    pub(in crate::debugger) fn ends_within(&self, limit: Duration) -> io::Result<bool> {
        match &self.0 {
            Editor::Held(process) => process.wait(limit),
            Editor::Gone => Ok(true),
            Editor::Unknown(reason) => Err(io::Error::other(reason.clone())),
        }
    }

    /// The same, as what the end of an adapter is judged with (DBG1_WC3_DESIGN.md 9.2).
    pub(in crate::debugger) fn state_within(&self, limit: Duration) -> EditorState {
        match self.ends_within(limit) {
            Ok(true) => EditorState::Ended,
            Ok(false) => EditorState::Running,
            Err(_) => EditorState::Unknown,
        }
    }
}

fn is_older(process: ProcessId, time: SystemTime) -> bool {
    let started = Duration::from_secs(process.start_seconds)
        + Duration::from_micros(process.start_microseconds);
    time.duration_since(SystemTime::UNIX_EPOCH)
        .is_ok_and(|time| started <= time)
}

/// Identifies the start of the running kernel: `KUSER_SHARED_DATA.BootId`, which the loader counts
/// up at every attempt to start the system, and which only the kernel writes.
///
/// The same value proves nothing: a shutdown with fast startup keeps the kernel and the value, but
/// ends the processes of the user. A different value says that the kernel was started again since,
/// which is not documented to mean anything about processes. Nothing may conclude from it alone
/// that a recorded process is gone; see DBG1_WC3_DESIGN.md 7.1 and its conditions of approval.
pub(in crate::debugger) fn boot_session() -> io::Result<String> {
    /// Where the system maps this page into every process, readable, for as long as it runs.
    const SHARED_DATA: usize = 0x7FFE_0000;
    const BOOT_ID: usize = 0x2C4;

    let address = std::ptr::with_exposed_provenance::<u32>(SHARED_DATA + BOOT_ID);
    // SAFETY: see above. The address is aligned, and the value is never written by this process.
    match unsafe { address.read_volatile() } {
        0 => Err(io::Error::other("the system has no boot ID")),
        id => Ok(id.to_string()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::debugger::platform::windows::test_support::{Helper, hiding, wait_until};
    use std::os::windows::io::AsRawHandle;
    use std::process::{Child, Command, Stdio};

    const LIMIT: Duration = Duration::from_secs(30);

    thread_local! {
        /// After how many entries `numbers` fails on this thread, and with which error.
        static LISTING_FAILS: std::cell::Cell<Option<(usize, u32)>> =
            const { std::cell::Cell::new(None) };
    }

    pub(super) fn listing_fails(read: usize) -> Option<u32> {
        LISTING_FAILS
            .get()
            .and_then(|(after, code)| (read >= after).then_some(code))
    }

    /// Until the value is dropped, every list of the processes that this thread makes fails with
    /// `code` after `after` entries, as if the system had failed there.
    pub(in crate::debugger::platform::windows) fn fail_listing(
        after: usize,
        code: u32,
    ) -> impl Drop {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                LISTING_FAILS.set(None);
            }
        }
        LISTING_FAILS.set(Some((after, code)));
        Restore
    }

    /// A list that fails is never taken for a shorter one.
    #[test]
    fn a_list_of_the_processes_that_fails_on_the_way_is_an_error() {
        use windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY;

        let complete = numbers().unwrap();
        assert!(complete.len() > 3);
        for after in [1, 2, complete.len() / 2] {
            let _failing = fail_listing(after, ERROR_NOT_ENOUGH_MEMORY);
            let error = numbers().unwrap_err();
            assert_eq!(error.raw_os_error(), Some(ERROR_NOT_ENOUGH_MEMORY as i32));
        }
        // Only this thread, and only as long as it is asked for.
        let _failing = fail_listing(1, ERROR_NOT_ENOUGH_MEMORY);
        let other = std::thread::spawn(numbers).join().unwrap();
        assert!(other.unwrap().len() > 3);
        drop(_failing);
        assert!(numbers().unwrap().len() > 3);
    }

    /// Ends with the exit code that it is told, or when its standard input ends.
    #[test]
    #[ignore = "launched as a child process by process tests"]
    fn waiting_helper() {
        println!("ready");
        if let Some(line) = io::stdin().lines().next() {
            std::process::exit(line.unwrap().parse().unwrap());
        }
    }

    fn helper() -> Helper {
        let mut helper = Helper::start(&mut Helper::command(module_path!(), "waiting_helper"));
        helper.expect("ready");
        helper
    }

    fn number(child: &Child) -> i32 {
        i32::try_from(child.id()).unwrap()
    }

    #[test]
    fn a_process_is_found_by_its_number_and_start_time() {
        let before = SystemTime::now() - Duration::from_secs(1);
        let helper = helper();
        let held = Process::with_number(number(&helper.child))
            .unwrap()
            .unwrap();
        assert_eq!(held.id().pid, number(&helper.child));
        assert!(!held.has_ended().unwrap());
        assert_eq!(held.exit_code().unwrap(), None);
        assert!(!is_older(held.id(), before));
        assert!(is_older(
            held.id(),
            SystemTime::now() + Duration::from_secs(1)
        ));

        let found = Process::find(held.id()).unwrap().unwrap();
        assert_eq!(found.id(), held.id());
        // Reading it again gives the same time, also from a record.
        let record = serde_json::to_string(&held.id()).unwrap();
        let record = serde_json::from_str::<ProcessId>(&record).unwrap();
        assert!(Process::find(record).unwrap().is_some());
    }

    /// The number is in use, but by another process than the recorded one.
    #[test]
    fn a_different_start_time_is_a_different_process() {
        let helper = helper();
        let id = Process::with_number(number(&helper.child))
            .unwrap()
            .unwrap()
            .id();
        let earlier = ProcessId {
            start_seconds: id.start_seconds - 1,
            ..id
        };
        let by_a_microsecond = ProcessId {
            start_microseconds: (id.start_microseconds + 1) % 1_000_000,
            ..id
        };
        for other in [earlier, by_a_microsecond] {
            assert!(Process::find(other).unwrap().is_none());
        }
        assert!(Process::find(id).unwrap().is_some());
        assert!(process_number_in_use(id.pid));
    }

    #[test]
    fn a_process_that_has_ended_is_known_as_long_as_it_is_held() {
        // The last one is the code that the system shows for a process that still runs.
        for code in [0_u32, 7, 259] {
            let mut helper = helper();
            let held = Process::with_number(number(&helper.child))
                .unwrap()
                .unwrap();
            helper.tell(&code.to_string());
            assert!(held.wait(LIMIT).unwrap());
            assert!(held.has_ended().unwrap());
            assert_eq!(held.exit_code().unwrap(), Some(code));
            // Its number is not free yet, so whoever asks now still gets this one.
            let again = Process::find(held.id()).unwrap().unwrap();
            assert!(again.has_ended().unwrap());
            assert!(!process_number_in_use(held.id().pid));

            let id = held.id();
            helper.child.wait().unwrap();
            drop((held, again, helper));
            // Now nobody holds it, apart from a moment in which the system still does.
            assert!(wait_until(LIMIT, || Process::find(id).unwrap().is_none()));
        }
    }

    #[test]
    fn the_recorded_exit_code_is_that_of_the_process_once_it_ends() {
        for code in [0, 1, 7, 259, 0xC000_0005_u32] {
            let mut helper = helper();
            let held = Process::with_number(number(&helper.child))
                .unwrap()
                .unwrap();
            assert_eq!(held.recorded_exit_code().unwrap(), None);
            helper.tell(&code.cast_signed().to_string());
            assert!(held.wait(LIMIT).unwrap());
            assert_eq!(held.recorded_exit_code().unwrap(), Some(code));
            // Also for whoever finds it only then.
            let again = Process::find(held.id()).unwrap().unwrap();
            assert_eq!(again.recorded_exit_code().unwrap(), Some(code));
        }
    }

    /// The system has the code before it shows the process as ended. A debugger keeps the process
    /// right there until it lets the end through, so nothing here depends on how long that takes.
    #[test]
    fn the_exit_code_is_recorded_before_the_process_is_shown_as_ended() {
        use crate::debugger::platform::windows::job::tests::{Debugged, new_job};
        use windows_sys::Win32::System::Threading::TerminateProcess;

        for code in [0, 1, 0xC000_0005_u32] {
            let job = new_job();
            let mut debugged = Debugged::start(&job);
            assert_eq!(debugged.process.recorded_exit_code().unwrap(), None);
            // SAFETY: plain system call on the handle of a child that this test started and holds.
            let told = unsafe { TerminateProcess(debugged.child.as_raw_handle(), code) };
            assert_ne!(told, 0, "{}", io::Error::last_os_error());
            let found = Process::find(debugged.process.id()).unwrap().unwrap();
            for process in [&debugged.process, &found] {
                assert!(!process.has_ended().unwrap());
                assert_eq!(process.exit_code().unwrap(), None);
                assert_eq!(process.recorded_exit_code().unwrap(), Some(code));
            }
            debugged.let_end();
            for process in [&debugged.process, &found] {
                assert_eq!(process.exit_code().unwrap(), Some(code));
                assert_eq!(process.recorded_exit_code().unwrap(), Some(code));
            }
        }
    }

    #[test]
    fn waiting_ends_with_the_process_or_the_limit() {
        let mut helper = helper();
        let held = Process::with_number(number(&helper.child))
            .unwrap()
            .unwrap();
        assert!(!held.wait(Duration::ZERO).unwrap());
        for limit in [Duration::from_micros(300), Duration::from_millis(80)] {
            let started = Instant::now();
            assert!(!held.wait(limit).unwrap());
            assert!(started.elapsed() >= limit);
            assert!(started.elapsed() < LIMIT);
        }
        std::thread::scope(|scope| {
            // Longer than the system can wait in one call.
            let waiting = scope.spawn(|| held.wait(Duration::MAX).unwrap());
            std::thread::sleep(Duration::from_millis(50));
            assert!(!waiting.is_finished());
            helper.child.kill().unwrap();
            assert!(waiting.join().unwrap());
        });
    }

    #[test]
    fn numbers_that_no_process_can_have_are_not_ended_processes() {
        for pid in [0, -4, i32::MIN] {
            let error = Process::with_number(pid).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{pid}");
            assert!(!process_number_in_use(pid));
        }
        // The system would take these for the number of this process.
        let this = i32::try_from(std::process::id()).unwrap();
        assert!(Process::with_number(this).unwrap().is_some());
        for pid in this + 1..this + 4 {
            assert!(Process::with_number(pid).unwrap().is_none(), "{pid}");
        }
        assert!(Process::with_number(i32::MAX - 3).unwrap().is_none());
    }

    /// The process exists and runs, but this one may not look at it.
    #[test]
    fn a_process_that_cannot_be_looked_at_has_not_ended() {
        let _hiding = hiding();
        let mut helper = helper();
        let pid = number(&helper.child);
        let id = Process::with_number(pid).unwrap().unwrap().id();
        give_up_debugging_others();
        deny_everything(&helper.child);

        let error = Process::with_number(pid).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains(&pid.to_string()), "{error}");
        assert!(Process::find(id).is_err());
        assert!(process_number_in_use(pid));
        let editor = EditorProcess::hold(pid, SystemTime::now());
        assert!(editor.ends_within(Duration::ZERO).is_err());
        helper.child.kill().unwrap();
    }

    /// Takes every access to a process of this test away from everyone who opens it later.
    pub(in crate::debugger::platform::windows) fn deny_everything(child: &impl AsRawHandle) {
        use crate::safe_file::windows_replace::Descriptor;
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};

        // Self-relative, with a list that has no entry.
        let mut bytes = vec![1, 0, 4, 0x80];
        bytes.extend([0; 12]);
        bytes.extend(20_u32.to_le_bytes());
        bytes.extend([2, 0, 8, 0, 0, 0, 0, 0]);
        let descriptor = Descriptor::from_bytes(&bytes);
        // SAFETY: the handle of a child has every access, and the descriptor is valid.
        let result = unsafe {
            SetKernelObjectSecurity(
                child.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                descriptor.as_ptr().cast_mut().cast(),
            )
        };
        assert_ne!(result, 0, "{}", io::Error::last_os_error());
    }

    /// With this privilege, which shells of administrators can pass on, every process can be
    /// opened. No test needs it.
    pub(in crate::debugger::platform::windows) fn give_up_debugging_others() {
        use windows_sys::Win32::Foundation::{CloseHandle, LUID};
        use windows_sys::Win32::Security::{
            AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
            TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let name = "SeDebugPrivilege\0".encode_utf16().collect::<Vec<_>>();
        let mut luid = LUID::default();
        let mut token = std::ptr::null_mut();
        // SAFETY: valid inputs and outputs. The token is closed once.
        unsafe {
            assert_ne!(
                LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid),
                0
            );
            assert_ne!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token),
                0
            );
            let privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: 0,
                }],
            };
            let adjusted = AdjustTokenPrivileges(
                token,
                0,
                &privileges,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            CloseHandle(token);
            assert_ne!(adjusted, 0);
        }
    }

    #[test]
    fn an_editor_is_held_from_the_claim_on() {
        let mut helper = helper();
        let pid = number(&helper.child);
        let editor = EditorProcess::hold(pid, SystemTime::now() + Duration::from_secs(1));
        assert!(!editor.ends_within(Duration::from_millis(20)).unwrap());
        // It claimed before this process started, so this is not the editor.
        let other = EditorProcess::hold(pid, SystemTime::now() - Duration::from_secs(3600));
        assert!(other.ends_within(Duration::ZERO).is_err());

        helper.child.kill().unwrap();
        helper.child.wait().unwrap();
        let held = Process::with_number(pid).unwrap().unwrap();
        drop(helper);
        assert!(editor.ends_within(LIMIT).unwrap());
        // It stays this answer, because the number cannot be used again.
        assert_eq!(Process::with_number(pid).unwrap().unwrap().id(), held.id());
        drop(held);
        assert!(editor.ends_within(Duration::ZERO).unwrap());
        drop(editor);

        // One that had ended before it could be held, and whose number is free again.
        let late = EditorProcess::hold(i32::MAX - 3, SystemTime::now());
        assert!(late.ends_within(Duration::ZERO).unwrap());
    }

    #[test]
    fn start_times_are_converted_exactly() {
        // 1970-01-01, and 2026-12-13 00:00:00.1234567 UTC.
        assert_eq!(since_epoch(116_444_736_000_000_000).unwrap(), (0, 0));
        assert_eq!(
            since_epoch(116_444_736_000_000_000 + 17_971_200_001_234_567).unwrap(),
            (1_797_120_000, 123_456)
        );
        assert!(since_epoch(0).is_err());
    }

    /// The system also keeps the number in the registry, where the analysis of DBG1-WA found it.
    #[test]
    fn the_boot_session_is_the_one_that_the_system_records() {
        let boot = boot_session().unwrap();
        assert_eq!(boot_session().unwrap(), boot);
        let key = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters";
        let output = Command::new("reg")
            .args(["query", key, "/v", "BootId"])
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        // Not every edition has the value.
        if let Some((_, value)) = text.rsplit_once("0x") {
            let value = u32::from_str_radix(value.trim(), 16).unwrap();
            assert_eq!(value.to_string(), boot);
        }
    }
}
