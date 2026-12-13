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
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::time::{Duration, Instant, SystemTime};

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, GetProcessTimes, INFINITE, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use crate::debugger::bridge::ProcessId;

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
        let number = u32::try_from(pid).ok().filter(|&number| number != 0);
        let number = number.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{pid} is not the number of a process"),
            )
        })?;
        let failed = |error: io::Error| {
            io::Error::new(
                error.kind(),
                format!("process {pid} cannot be looked up: {error}"),
            )
        };
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        // SAFETY: plain system call.
        let handle = unsafe { OpenProcess(access, 0, number) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            // The other parameters are valid, so this is about the number. Everything else, above
            // all a denied access, is about a process that exists.
            return match error.raw_os_error() {
                Some(code) if code == ERROR_INVALID_PARAMETER as i32 => Ok(None),
                _ => Err(failed(error)),
            };
        }
        // SAFETY: a successful call returns an owned handle.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // The system ignores the lowest two bits of the number that it is asked for.
        // SAFETY: plain system call on an open handle.
        match unsafe { GetProcessId(handle.as_raw_handle()) } {
            0 => return Err(failed(io::Error::last_os_error())),
            actual if actual != number => return Ok(None),
            _ => {}
        }
        let (start_seconds, start_microseconds) =
            start_time(&handle).and_then(since_epoch).map_err(failed)?;
        Ok(Some(Self {
            handle,
            id: ProcessId {
                pid,
                start_seconds,
                start_microseconds,
            },
        }))
    }

    /// Holds the recorded process. `None` if it has ended and nobody has it open any more,
    /// whether or not another process has its number now.
    pub(in crate::debugger) fn find(id: ProcessId) -> io::Result<Option<Self>> {
        Ok(Self::with_number(id.pid)?.filter(|found| found.id == id))
    }

    pub(in crate::debugger) fn id(&self) -> ProcessId {
        self.id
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
        let mut code = 0;
        // SAFETY: plain system call on an open handle with a valid output.
        if unsafe { GetExitCodeProcess(self.handle.as_raw_handle(), &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Some(code))
    }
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
}

fn is_older(process: ProcessId, time: SystemTime) -> bool {
    let started = Duration::from_secs(process.start_seconds)
        + Duration::from_micros(process.start_microseconds);
    time.duration_since(SystemTime::UNIX_EPOCH)
        .is_ok_and(|time| started <= time)
}

/// Identifies the running system. A process recorded under another value is gone.
///
/// It is the count of starts that the kernel shows every process (`KUSER_SHARED_DATA.BootId`),
/// which only the next start of a kernel changes. That includes every restart. A shutdown with
/// fast startup is none: the same kernel goes on afterwards, with the same value. That is the safe
/// side, because the same value proves nothing. What was recorded is then looked up like any other
/// process.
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
mod tests {
    use super::*;
    use crate::debugger::platform::windows::test_support::{Helper, wait_until};
    use std::process::{Child, Command, Stdio};

    const LIMIT: Duration = Duration::from_secs(30);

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
    fn deny_everything(child: &Child) {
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
    fn give_up_debugging_others() {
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
