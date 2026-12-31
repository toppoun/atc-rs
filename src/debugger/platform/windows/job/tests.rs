use super::*;
use crate::debugger::platform::windows::process::tests::fail_listing;
use crate::debugger::platform::windows::process::tests::{
    deny_everything, give_up_debugging_others,
};
use crate::debugger::platform::windows::spawn::{Launch, Suspended};
use crate::debugger::platform::windows::test_support::{
    Helper, Member, hiding, idle_child, idle_program, quiet, system_program, wait_until,
};
use std::cell::Cell;
use std::os::windows::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use windows_sys::Win32::Foundation::{
    CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_NOT_ENOUGH_QUOTA, EXCEPTION_BREAKPOINT, GetHandleInformation, HANDLE_FLAG_INHERIT,
    STATUS_THREAD_IS_TERMINATING,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CREATE_PROCESS_DEBUG_EVENT, ContinueDebugEvent, DEBUG_EVENT, EXCEPTION_DEBUG_EVENT,
    EXIT_PROCESS_DEBUG_EVENT, LOAD_DLL_DEBUG_EVENT, WaitForDebugEvent,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CreateEventW, DEBUG_ONLY_THIS_PROCESS,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

const LIMIT: Duration = Duration::from_secs(30);
const NAME: &str = "ATC_TEST_JOB";
const KILL: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
/// A number that no process has.
const NOBODY: i32 = i32::MAX - 3;

fn unused_name() -> String {
    job_name(&SessionId::random().unwrap(), AdapterInstanceId(1))
}

pub(in crate::debugger::platform::windows) fn new_job() -> Job {
    Job::create(&unused_name()).unwrap()
}

/// Gives the job these limits, as any process with a handle to it can.
pub(in crate::debugger::platform::windows) fn limit_to(job: &Job, flags: u32) {
    job.set_limits(flags).unwrap();
}

/// What to tell [`Job::end`] if no other process has a handle to the job.
pub(in crate::debugger::platform::windows) fn alone() -> io::Result<bool> {
    Ok(true)
}

/// A job without a name, like the one in which an editor has its processes.
fn editor_job(limits: u32) -> Job {
    // SAFETY: plain system call. A successful one returns an owned handle.
    let handle = unsafe {
        let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        assert!(!handle.is_null());
        OwnedHandle::from_raw_handle(handle)
    };
    let job = Job::from_handle(handle);
    job.set_limits(limits).unwrap();
    job
}

fn assign(job: &Job, process: &impl std::os::windows::io::AsRawHandle) {
    try_assign(job, process).unwrap();
}

/// Puts a process that runs already into the job. What it starts from then on is in it as well.
pub(in crate::debugger) fn try_assign(
    job: &Job,
    process: &impl std::os::windows::io::AsRawHandle,
) -> io::Result<()> {
    // SAFETY: plain system call on open handles.
    let assigned =
        unsafe { AssignProcessToJobObject(job.handle.as_raw_handle(), process.as_raw_handle()) };
    if assigned == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// How many processes ever were in the job, and how many it counts as active.
pub(in crate::debugger::platform::windows) fn counts(job: &Job) -> (u32, u32) {
    let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: an open handle and a valid output of the stated size.
    let asked = unsafe {
        QueryInformationJobObject(
            job.handle.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&raw mut counts).cast(),
            size_of_val(&counts) as u32,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(asked, 0);
    (counts.TotalProcesses, counts.ActiveProcesses)
}

fn limits(job: &Job) -> JOBOBJECT_BASIC_LIMIT_INFORMATION {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: an open handle and a valid output of the stated size.
    let asked = unsafe {
        QueryInformationJobObject(
            job.handle.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of_val(&limits) as u32,
            std::ptr::null_mut(),
        )
    };
    assert_ne!(asked, 0);
    limits.BasicLimitInformation
}

fn members(job: &Job) -> Vec<Process> {
    let (mut members, mut lost) = (Vec::new(), Vec::new());
    job.hold_members(&mut members, &mut lost).unwrap();
    assert!(lost.is_empty(), "{lost:?}");
    members
}

fn all_end(processes: &[Process]) -> bool {
    let started = Instant::now();
    let left = || LIMIT.saturating_sub(started.elapsed());
    processes
        .iter()
        .all(|process| process.wait(left()).unwrap())
}

fn own() -> Vec<Vec<u8>> {
    access::own_accounts().unwrap()
}

pub(in crate::debugger::platform::windows) fn has_living_member(job: &Job) -> bool {
    let numbers = process::numbers().unwrap();
    let look = job.look(&numbers, &HashMap::new(), &own()).unwrap();
    let mut members = look.members.iter();
    members.any(|member| !member.has_ended().unwrap())
}

fn held(child: &Child) -> Process {
    let number = i32::try_from(child.id()).unwrap();
    Process::with_number(number).unwrap().unwrap()
}

/// The processes that `parent` started, as the system recorded it. This is only true while the
/// parent is held, and nothing but a test may rely on it.
///
/// The system records the number of the parent as it was when a process was made, and numbers are
/// used again: a process that an earlier owner of the same number made (a Discord of the user, in
/// DBG1_WD_REVIEW_R1.md chapter 6) also names it. Such a process started before `parent`, so it is
/// left out. One whose start cannot be read is not known to be a child, and is left out as well,
/// with a note; this list is only ever waited for, never ended.
fn children(parent: &Process) -> Vec<Process> {
    let born = |process: &Process| {
        let id = process.id();
        (id.start_seconds, id.start_microseconds)
    };
    let mut children = Vec::new();
    // SAFETY: plain system calls on an open snapshot, with an entry of the stated size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..PROCESSENTRY32W::default()
        };
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found != 0 {
            if i32::try_from(entry.th32ParentProcessID).unwrap() == parent.id().pid {
                children.push(i32::try_from(entry.th32ProcessID).unwrap());
            }
            found = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    children
        .into_iter()
        .filter_map(|number| match Process::with_number(number) {
            Ok(found) => found.filter(|child| born(child) >= born(parent)),
            Err(error) => {
                eprintln!("left out process {number}, which names the parent: {error}");
                None
            }
        })
        .collect()
}

/// Starts other programs when it is told to, in whatever job it is.
#[test]
#[ignore = "launched as a child process by job tests"]
#[allow(clippy::zombie_processes)]
fn member_helper() {
    println!("ready");
    for line in io::stdin().lines() {
        match line.unwrap().as_str() {
            "child" => println!("child {}", idle_program().spawn().unwrap().id()),
            "leave" => {
                let mut command = idle_program();
                let left = command.creation_flags(CREATE_BREAKAWAY_FROM_JOB).spawn();
                println!("left {:?}", left.map_err(|error| error.kind()).err());
            }
            // Starts processes without a pause, also while it is being ended.
            "busy" => {
                for _ in 0..4 {
                    std::thread::spawn(|| {
                        loop {
                            let _ = Command::new(system_program("cmd.exe"))
                                .args(["/d", "/c", "exit"])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn();
                        }
                    });
                }
                println!("busy");
            }
            "end" => return,
            other => panic!("{other}"),
        }
    }
}

pub(in crate::debugger::platform::windows) fn member_command() -> Command {
    Helper::command(module_path!(), "member_helper")
}

pub(in crate::debugger::platform::windows) fn start_member(job: &Job) -> Member {
    let mut member = Member::start(job, &member_command());
    member.expect("ready");
    member
}

/// Plays the owner or the host of an adapter until it is ended.
#[test]
#[ignore = "launched as a child process by job tests"]
fn holder_helper() {
    let name = std::env::var(NAME).unwrap();
    let mut started = Vec::new();
    let mut job = None;
    println!("ready");
    for line in io::stdin().lines() {
        match line.unwrap().as_str() {
            "create" => job = Some(Job::create(&name).unwrap()),
            "open" => job = Some(Job::open(&name).unwrap().unwrap()),
            "family" => {
                let member = Member::start(job.as_ref().unwrap(), &idle_child());
                println!("number {}", member.process.id().pid);
                started.push((None, member));
            }
            "suspended" => {
                let job = job.as_ref().unwrap();
                let (suspended, member) = Member::suspended(job, &idle_program());
                println!("number {}", member.process.id().pid);
                started.push((Some(suspended), member));
            }
            "forever" => {
                println!("starting");
                loop {
                    drop(Member::suspended(job.as_ref().unwrap(), &idle_program()));
                }
            }
            other => panic!("{other}"),
        }
        println!("done");
    }
}

fn start_holder(name: &str, command: &str) -> Helper {
    let mut holder =
        Helper::start(Helper::command(module_path!(), "holder_helper").env(NAME, name));
    holder.expect("ready");
    holder.tell(command);
    holder.expect("done");
    holder
}

fn start_process(holder: &mut Helper, command: &str) -> Process {
    holder.tell(command);
    let number = holder.expect("number ").parse().unwrap();
    holder.expect("done");
    Process::with_number(number).unwrap().unwrap()
}

/// A member with a debugger, which is the thread that started it. When it is told to end, it does
/// not before its debugger has taken note of that.
pub(in crate::debugger) struct Debugged {
    pub(in crate::debugger) process: Process,
    pub(in crate::debugger) child: Child,
}

impl Debugged {
    pub(in crate::debugger) fn start(job: &Job) -> Self {
        let child = idle_program()
            .creation_flags(DEBUG_ONLY_THIS_PROCESS)
            .spawn()
            .unwrap();
        assign(job, &child);
        let process = held(&child);
        let mut debugged = Self { process, child };
        // Until it runs and has nothing more to report.
        while debugged.go_on(500).is_some() {}
        debugged
    }

    /// Lets it go on after the next event, if there is one within `milliseconds`.
    fn go_on(&mut self, milliseconds: u32) -> Option<i32> {
        let mut event = DEBUG_EVENT::default();
        // SAFETY: a valid output. The code of the event says which member of the union is valid,
        // and the debugger has to close the file handles in it.
        unsafe {
            if WaitForDebugEvent(&mut event, milliseconds) == 0 {
                return None;
            }
            let mut answer = DBG_CONTINUE;
            match event.dwDebugEventCode {
                CREATE_PROCESS_DEBUG_EVENT => {
                    CloseHandle(event.u.CreateProcessInfo.hFile);
                }
                LOAD_DLL_DEBUG_EVENT => {
                    CloseHandle(event.u.LoadDll.hFile);
                }
                EXCEPTION_DEBUG_EVENT
                    if event.u.Exception.ExceptionRecord.ExceptionCode != EXCEPTION_BREAKPOINT =>
                {
                    answer = DBG_EXCEPTION_NOT_HANDLED;
                }
                _ => {}
            }
            let went_on = ContinueDebugEvent(event.dwProcessId, event.dwThreadId, answer);
            assert_ne!(went_on, 0);
        }
        Some(event.dwDebugEventCode as i32)
    }

    pub(in crate::debugger) fn let_end(&mut self) {
        while self.go_on(30_000).unwrap() != EXIT_PROCESS_DEBUG_EVENT as i32 {}
        self.child.wait().unwrap();
    }
}

/// A test that fails before `let_end` would leave the process until this program ends. If nobody
/// may look at it, that makes every other end unclear meanwhile. So it is ended here, and since it
/// does not end before its debugger has let that through, this goes on to the end of it, but only
/// for a while and without a panic.
impl Drop for Debugged {
    fn drop(&mut self) {
        if matches!(self.process.has_ended(), Ok(true)) {
            return;
        }
        let _ = self.child.kill();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let mut event = DEBUG_EVENT::default();
            // SAFETY: a valid output. The code of the event says which member of the union is
            // valid, and the debugger has to close the file handles in it.
            unsafe {
                if WaitForDebugEvent(&mut event, 1000) == 0 {
                    continue;
                }
                match event.dwDebugEventCode {
                    CREATE_PROCESS_DEBUG_EVENT => {
                        CloseHandle(event.u.CreateProcessInfo.hFile);
                    }
                    LOAD_DLL_DEBUG_EVENT => {
                        CloseHandle(event.u.LoadDll.hFile);
                    }
                    _ => {}
                }
                ContinueDebugEvent(event.dwProcessId, event.dwThreadId, DBG_CONTINUE);
            }
            if event.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT {
                break;
            }
        }
        let _ = self.process.wait(Duration::from_secs(5));
    }
}

#[test]
fn a_job_is_private_and_made_only_once() {
    let _quiet = quiet();
    let session = SessionId::random().unwrap();
    assert_eq!(
        job_name(&session, AdapterInstanceId(7)),
        format!(r"Local\atc-debugger-{session}-7")
    );
    let name = unused_name();
    assert!(Job::open(&name).unwrap().is_none());
    let job = Job::create(&name).unwrap();
    // `JOB_OBJECT_ALL_ACCESS`.
    access::assert_only_this_user(&job.handle, 0x001F_003F);
    let mut flags = u32::MAX;
    // SAFETY: an open handle and a valid output.
    let asked = unsafe { GetHandleInformation(job.handle.as_raw_handle(), &mut flags) };
    assert_ne!(asked, 0);
    assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
    assert_eq!(limits(&job).LimitFlags, KILL);

    // The second attempt fails, and leaves the job and what is in it alone.
    let member = Member::start(&job, &idle_program());
    let error = Job::create(&name).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert!(!member.process.wait(Duration::from_millis(50)).unwrap());
    let opened = Job::open(&name).unwrap().unwrap();
    assert!(opened.contains(&member.process).unwrap());
    assert_eq!(opened.end(&alone, LIMIT), Ending::Confirmed);
    assert!(member.process.has_ended().unwrap());

    // The name is free only when nobody has a handle any more. What gets it then is a new job.
    drop(job);
    assert!(Job::create(&name).is_err());
    drop(opened);
    assert!(Job::open(&name).unwrap().is_none());
    assert_eq!(counts(&Job::create(&name).unwrap()), (0, 0));
}

#[test]
fn another_kind_of_object_with_the_name_is_not_a_job() {
    let name = unused_name();
    // SAFETY: plain system call. A successful one returns an owned handle.
    let _event = unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, wide(&name).as_ptr());
        assert!(!event.is_null());
        OwnedHandle::from_raw_handle(event)
    };
    assert!(Job::create(&name).is_err());
    // This is not the answer "nobody has a handle to it".
    assert!(Job::open(&name).is_err());
}

/// Whatever the job says right after `TerminateJobObject`, `end` confirms only what has ended.
///
/// These are two things. That the job is empty too early is something that the system does. It may
/// not show up, and then this says so. That a confirmed end is one is the contract, which must hold
/// in every round. An `end` that believes the job is found out here only if the first thing shows
/// up, but always by `a_member_that_was_told_to_end_is_not_gone_before_it_has_ended`.
#[test]
fn a_job_is_empty_before_its_processes_have_ended() {
    let _quiet = quiet();
    let mut early = 0;
    for _ in 0..10 {
        let job = new_job();
        let members = (0..15)
            .map(|_| Member::start(&job, &idle_program()))
            .collect::<Vec<_>>();
        job.terminate().unwrap();
        let is_empty = counts(&job).1 == 0 && job.member_numbers().unwrap().is_empty();
        let runs = |member: &Member| !member.process.has_ended().unwrap();
        early += usize::from(is_empty && members.iter().any(runs));

        assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
        assert!(!members.iter().any(runs));
    }
    if early == 0 {
        eprintln!("not observed: no job was empty while a process of it still ran");
    }
}

/// The owner ends the program of an adapter that the editor ends but that does not end (F-3 of
/// DBG1-WF): only the process with that number and start time, and only while it is a member of the
/// job. The other members go on.
#[test]
fn only_the_recorded_member_is_ended() {
    let _quiet = quiet();
    let job = new_job();
    let ended = Member::start(&job, &idle_program());
    let other = Member::start(&job, &idle_program());
    let outside = new_job();
    let stranger = Member::start(&outside, &idle_program());

    // Another start time names another process.
    let mut wrong = ended.process.id();
    wrong.start_microseconds = wrong.start_microseconds.wrapping_add(1);
    assert!(!job.end_member(wrong).unwrap());
    // A process of another job is not ended through this one.
    assert!(!job.end_member(stranger.process.id()).unwrap());
    assert!(!stranger.process.has_ended().unwrap());

    let id = ended.process.id();
    assert!(job.end_member(id).unwrap());
    assert!(ended.process.wait(LIMIT).unwrap());
    assert!(!other.process.has_ended().unwrap());
    assert!(!stranger.process.has_ended().unwrap());
    // Once nobody holds it, nothing has that number with that start time any more.
    drop(ended);
    assert!(!job.end_member(id).unwrap());
    job.terminate().unwrap();
    outside.terminate().unwrap();
}

#[test]
fn a_member_that_was_told_to_end_is_not_gone_before_it_has_ended() {
    let _quiet = quiet();
    let job = new_job();
    let mut debugged = Debugged::start(&job);
    let id = debugged.process.id();
    job.terminate().unwrap();
    // None of this is the end of it.
    assert_eq!(counts(&job).1, 0);
    assert!(job.member_numbers().unwrap().is_empty());
    assert!(!debugged.process.has_ended().unwrap());

    let limit = Duration::from_secs(1);
    let started = Instant::now();
    let still_runs = Ending::Unconfirmed {
        running: vec![id],
        unclear: Vec::new(),
    };
    assert_eq!(job.end(&alone, limit), still_runs);
    assert!(started.elapsed() >= limit);
    assert!(started.elapsed() < LIMIT);

    debugged.let_end();
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
    assert!(debugged.process.has_ended().unwrap());
}

/// The first list of processes is too old to have a process that still runs. What tells that is
/// another one in it, which can have started that process: a member that has ended since, or a
/// process that is gone, so that nobody knows whether it was one.
#[test]
fn a_list_that_is_too_old_is_not_the_last_one() {
    let _quiet = quiet();
    let job = new_job();
    let mut debugged = Debugged::start(&job);
    let former = Member::start(&job, &idle_program()).process;
    job.terminate().unwrap();
    assert!(former.wait(LIMIT).unwrap());

    for number in [former.id().pid, NOBODY] {
        let looks = Cell::new(0);
        let numbers = || {
            looks.set(looks.get() + 1);
            match looks.get() {
                1 => Ok(vec![number]),
                _ => process::numbers(),
            }
        };
        assert_eq!(
            job.end_by(&alone, Duration::from_secs(1), &numbers),
            Ending::Unconfirmed {
                running: vec![debugged.process.id()],
                unclear: Vec::new(),
            }
        );
        assert_eq!(looks.get(), 2);
    }
    debugged.let_end();
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);

    // A number that cannot be looked up is neither one of the job nor one of somebody else.
    assert!(job.look(&[-4], &HashMap::new(), &own()).is_err());
    // Processes that are gone are in every list of a busy system. They do not prevent the end.
    let numbers = || Ok(vec![NOBODY]);
    assert_eq!(job.end_by(&alone, LIMIT, &numbers), Ending::Confirmed);
}

/// Not even a job that could not be closed, and in which every look finds another process, keeps
/// this going.
#[test]
fn the_limit_holds_while_members_keep_appearing() {
    let _quiet = quiet();
    let job = new_job();
    let appearing = || {
        job.set_limits(KILL).unwrap();
        drop(Member::start(&job, &idle_program()));
        process::numbers()
    };
    let limit = Duration::from_millis(300);
    let started = Instant::now();
    // Whether the last one still ran at the limit or there was no time to look again.
    let ending = job.end_by(&alone, limit, &appearing);
    assert_ne!(ending, Ending::Confirmed);
    assert!(started.elapsed() >= limit);
    assert!(started.elapsed() < LIMIT);
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

/// How such a list comes about.
#[test]
fn a_child_can_be_missing_in_a_list_that_has_its_parent() {
    let _quiet = quiet();
    let job = new_job();
    let mut parent = start_member(&job);
    let numbers = process::numbers().unwrap();
    parent.tell("child");
    let child = parent.expect("child ").parse().unwrap();
    parent.tell("end");
    assert!(parent.process.wait(LIMIT).unwrap());
    let child = Process::with_number(child).unwrap().unwrap();

    let mut look = job.look(&numbers, &HashMap::new(), &own()).unwrap();
    let parent = look.members.pop().unwrap();
    assert!(look.members.is_empty());
    // No member that is listed runs, but there is one that does.
    assert!(parent.has_ended().unwrap());
    assert!(!child.has_ended().unwrap());

    let ended = HashMap::from([(parent.id().pid, parent)]);
    let look = job
        .look(&process::numbers().unwrap(), &ended, &own())
        .unwrap();
    assert_eq!(look.members.len(), 1);
    assert_eq!(look.members[0].id(), child.id());
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
    assert!(child.has_ended().unwrap());
}

#[test]
fn members_that_keep_starting_others_all_end() {
    let _quiet = quiet();
    for round in 0..12 {
        let job = new_job();
        let mut members = [start_member(&job), start_member(&job)];
        for member in &mut members {
            member.tell("busy");
            member.expect("busy");
        }
        std::thread::sleep(Duration::from_millis(20 + round * 3));
        assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
        let before = counts(&job);
        assert!(before.0 > 2, "{before:?}");
        assert_eq!(before.1, 0);
        assert!(!has_living_member(&job));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(counts(&job), before);
        assert!(!has_living_member(&job));
    }
}

#[test]
fn nothing_joins_a_job_that_is_closed() {
    let _quiet = quiet();
    let job = new_job();
    // Also not by way of a job inside this one, which has no such limit itself.
    let inner = editor_job(KILL);
    let (suspended, mut member) = Member::suspended(&job, &member_command());
    assign(&inner, &member.with_every_right());
    suspended.resume().unwrap();
    member.expect("ready");
    member.tell("busy");
    member.expect("busy");
    assert!(wait_until(LIMIT, || counts(&job).0 > 5));
    assert_eq!(counts(&inner).0, counts(&job).0);

    job.close().unwrap();
    let before = counts(&job);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(counts(&job).0, before.0);
    // It keeps others out, but does nothing to those that are in it.
    assert!(!member.process.has_ended().unwrap());
    assert_ne!(limits(&job).LimitFlags & KILL, 0);

    // To end a job includes closing it.
    let ended = new_job();
    for job in [&job, &ended] {
        assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
    }
    let before = counts(&job);
    let program = system_program("ping.exe");
    let nothing = std::fs::File::open("NUL").unwrap();
    for closed in [&job, &inner, &ended] {
        let launch = Launch {
            program: &program,
            arguments: &[],
            directory: &std::env::temp_dir(),
            environment: &[],
            stdin: nothing.as_handle(),
            stdout: nothing.as_handle(),
            stderr: nothing.as_handle(),
        };
        let error = Suspended::create(closed, &launch).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_NOT_ENOUGH_QUOTA as i32));
    }
    assert_eq!(counts(&job), before);
}

#[test]
fn the_end_is_not_confirmed_while_the_host_may_start_processes() {
    let _quiet = quiet();
    let job = new_job();
    let member = Member::start(&job, &idle_program());
    let limit = Duration::from_millis(500);
    let unclear = |ending: Ending| match ending {
        Ending::Unconfirmed { running, unclear } if running.is_empty() => unclear.join("; "),
        other => panic!("{other:?}"),
    };
    let started = Instant::now();
    let reason = unclear(job.end(&|| Ok(false), limit));
    assert!(reason.contains("may still start"), "{reason}");
    assert!(started.elapsed() >= limit);
    // The members ended all the same.
    assert!(member.process.has_ended().unwrap());

    let no_lock = || Err(io::Error::other("no lock file"));
    let reason = unclear(job.end(&no_lock, limit));
    assert!(reason.contains("no lock file"), "{reason}");
    let no_list = || Err(io::Error::other("no list"));
    let reason = unclear(job.end_by(&alone, limit, &no_list));
    assert!(reason.contains("no list"), "{reason}");

    // The host stops a little later.
    let asked = Cell::new(0);
    let stops = || {
        asked.set(asked.get() + 1);
        Ok(asked.get() > 3)
    };
    assert_eq!(job.end(&stops, LIMIT), Ending::Confirmed);
    assert!(asked.get() > 3);
}

/// Takes from everyone who opens the process later every right, or all but `mask` from this user.
pub(in crate::debugger) fn restrict(
    process: &impl std::os::windows::io::AsRawHandle,
    mask: Option<u32>,
) {
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};

    let Some(mask) = mask else {
        return deny_everything(process);
    };
    let descriptor = access::only_this_user_may(mask);
    // SAFETY: a handle that may change the list, and a valid descriptor.
    let set = unsafe {
        SetKernelObjectSecurity(
            process.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor.as_ptr().cast_mut().cast(),
        )
    };
    assert_ne!(set, 0, "{}", io::Error::last_os_error());
}

/// What the end found out, if it found out nothing.
fn unclear(ending: Ending) -> (Vec<ProcessId>, Vec<String>) {
    match ending {
        Ending::Unconfirmed { running, unclear } => (running, unclear),
        Ending::Confirmed => panic!("confirmed"),
    }
}

/// M-1 of the review R1. A member that nobody may look at is not in the list of the job any more
/// once it was told to end, by the host for example, and in this case it does not end before its
/// debugger lets it. Every `end` meanwhile, also a second one, must not confirm.
#[test]
fn a_hidden_member_that_was_told_to_end_before_is_not_overlooked() {
    let _hiding = hiding();
    give_up_debugging_others();
    let job = new_job();
    let mut debugged = Debugged::start(&job);
    restrict(&debugged.child, None);
    let number = debugged.process.id().pid;
    let denied = Process::with_number(number).unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    job.terminate().unwrap();
    assert!(job.member_numbers().unwrap().is_empty());

    for round in 0..2 {
        let started = Instant::now();
        let (running, reasons) = unclear(job.end(&alone, Duration::from_secs(2)));
        assert!(started.elapsed() < LIMIT);
        assert!(running.is_empty(), "{round}: {running:?}");
        let about = format!("process {number} ");
        let reason = reasons.iter().find(|reason| reason.starts_with(&about));
        assert!(
            reason.is_some_and(|reason| reason.contains("belongs to this user")),
            "{round}: {reasons:?}"
        );
        assert!(!debugged.process.has_ended().unwrap(), "{round}");
    }
    debugged.let_end();
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

/// The same with a member that may be looked at, but not waited for.
#[test]
fn a_member_that_cannot_be_waited_for_is_not_overlooked() {
    let _hiding = hiding();
    give_up_debugging_others();
    let job = new_job();
    let mut debugged = Debugged::start(&job);
    restrict(&debugged.child, Some(PROCESS_QUERY_LIMITED_INFORMATION));
    let number = debugged.process.id().pid;
    job.terminate().unwrap();

    let (running, reasons) = unclear(job.end(&alone, Duration::from_secs(2)));
    assert!(running.is_empty());
    let about = format!("process {number} ");
    let reason = reasons.iter().find(|reason| reason.starts_with(&about));
    assert!(
        reason.is_some_and(|reason| reason.contains("cannot be waited for")),
        "{reasons:?}"
    );
    debugged.let_end();
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

/// What a look concludes about processes that it may not open to wait for them. The accounts that
/// it is given stand for those of this process. The second one plays its default owner, so it is
/// the real owner of what this process starts: the user, or the administrators where the tests run
/// elevated, as on the runners of the CI. The first one, `S-1-1-0`, owns no process.
#[test]
fn what_may_not_be_looked_at_is_judged_by_its_owner() {
    let _hiding = hiding();
    give_up_debugging_others();
    let job = new_job();
    let nobody = vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];

    // Outside the job: one that may be looked at, and one that may not. Both are ended also if
    // this test fails, since a hidden process of this user makes every other end unclear.
    let visible = Ended(idle_program().spawn().unwrap());
    let hidden = Ended(idle_program().spawn().unwrap());
    // Read while it may still be read, with the handle of its parent.
    let owner = access::owner(std::os::windows::io::AsHandle::as_handle(&hidden.0)).unwrap();
    assert!(own().contains(&owner), "{owner:?} is none of {:?}", own());
    restrict(&visible.0, Some(PROCESS_QUERY_LIMITED_INFORMATION));
    restrict(&hidden.0, None);
    let number = |child: &Ended| i32::try_from(child.0.id()).unwrap();
    assert_eq!(
        job.restricted(number(&visible), &own()).unwrap(),
        Restricted::Outside
    );
    // It is not known that it is outside, so it counts as a possible member.
    let possible = job.restricted(number(&hidden), &own()).unwrap();
    assert!(matches!(possible, Restricted::Unknown(_)), "{possible:?}");
    let as_default_owner = [nobody.clone(), owner];
    let possible = job.restricted(number(&hidden), &as_default_owner).unwrap();
    assert!(matches!(possible, Restricted::Unknown(_)), "{possible:?}");
    let of_another_account = job.restricted(number(&hidden), &[nobody]).unwrap();
    assert_eq!(of_another_account, Restricted::Beyond);
    assert_eq!(job.restricted(NOBODY, &own()).unwrap(), Restricted::Gone);
}

/// A child that is ended when this value is dropped, also by a test that fails.
struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Most of the system may not be looked at. None of it must keep every end from being confirmed.
#[test]
fn processes_of_others_do_not_make_an_end_unclear() {
    let _quiet = quiet();
    let job = new_job();
    let (mut denied, mut beyond) = (0, 0);
    for number in process::numbers().unwrap() {
        if let Err(error) = Process::with_number(number) {
            if error.kind() != io::ErrorKind::PermissionDenied {
                continue;
            }
            denied += 1;
            match job.restricted(number, &own()).unwrap() {
                Restricted::Beyond => beyond += 1,
                Restricted::Unknown(reason) => panic!("process {number}: {reason}"),
                Restricted::Outside | Restricted::Gone => {}
            }
        }
    }
    eprintln!("{denied} processes may not be looked at, {beyond} of them belong to others");
    if denied == 0 {
        eprintln!("not observed: every process of this system may be looked at");
    }
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

/// L-7 of the review R1. A list of the processes that fails on the way is not a shorter list: the
/// member that only a look at the system finds may be after the place where it failed.
#[test]
fn a_list_of_the_processes_that_fails_never_confirms() {
    let _quiet = quiet();
    let job = new_job();
    let mut debugged = Debugged::start(&job);
    job.terminate().unwrap();
    let complete = process::numbers().unwrap().len();
    for after in [1, complete / 2] {
        let _failing = fail_listing(after, ERROR_NOT_ENOUGH_MEMORY);
        let (_, reasons) = unclear(job.end(&alone, Duration::from_millis(500)));
        assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("cannot be looked at")),
            "{reasons:?}"
        );
        assert!(!debugged.process.has_ended().unwrap());
    }
    debugged.let_end();
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

#[test]
fn a_member_that_nobody_may_look_at_makes_the_end_unclear() {
    let _hiding = hiding();
    give_up_debugging_others();
    let job = new_job();
    let hidden = Member::start(&job, &idle_program());
    let other = Member::start(&job, &idle_program());
    deny_everything(&hidden.with_every_right());
    let number = hidden.process.id().pid;
    assert!(Process::with_number(number).is_err());

    let Ending::Unconfirmed { running, unclear } = job.end(&alone, LIMIT) else {
        panic!("confirmed without a look at process {number}");
    };
    assert!(running.is_empty());
    assert_eq!(unclear.len(), 1, "{unclear:?}");
    assert!(
        unclear[0].contains(&format!("process {number} ")),
        "{unclear:?}"
    );
    // The others were waited for, and this one was told to end as well.
    assert!(other.process.has_ended().unwrap());
    assert!(hidden.process.wait(LIMIT).unwrap());
}

#[test]
fn only_the_processes_of_the_job_end() {
    let _quiet = quiet();
    let job = new_job();
    let other_job = new_job();
    let family = Member::start(&job, &idle_child());
    assert!(wait_until(LIMIT, || members(&job).len() >= 2));
    let of_the_job = members(&job);
    assert!(of_the_job.iter().any(|one| one.id() == family.process.id()));
    let of_the_other = Member::start(&other_job, &idle_program());
    let mut without_a_job = idle_program().spawn().unwrap();

    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
    assert!(of_the_job.iter().all(|one| one.has_ended().unwrap()));
    assert!(
        !of_the_other
            .process
            .wait(Duration::from_millis(50))
            .unwrap()
    );
    assert!(without_a_job.try_wait().unwrap().is_none());
    assert!(!job.contains(&of_the_other.process).unwrap());
    without_a_job.kill().unwrap();
    without_a_job.wait().unwrap();
    assert_eq!(other_job.end(&alone, LIMIT), Ending::Confirmed);

    // A job in which nothing was started, and one that was ended before.
    assert_eq!(new_job().end(&alone, LIMIT), Ending::Confirmed);
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

#[test]
fn a_member_cannot_start_a_process_outside_the_job() {
    let job = new_job();
    let mut member = start_member(&job);
    member.tell("leave");
    assert_eq!(member.expect("left "), "Some(PermissionDenied)");
    assert_eq!(counts(&job), (1, 1));
}

/// More of them than the first attempt to list them has room for.
#[test]
fn every_member_is_listed() {
    let _quiet = quiet();
    let job = new_job();
    let made = (0..70)
        .map(|_| Member::suspended(&job, &idle_program()))
        .collect::<Vec<_>>();
    let mut expected = made
        .iter()
        .map(|(_, member)| member.process.id().pid)
        .collect::<Vec<_>>();
    let mut listed = job.member_numbers().unwrap();
    expected.sort_unstable();
    listed.sort_unstable();
    assert_eq!(listed, expected);
    assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
}

/// The owner and the host of an adapter are other processes here, and this one has no handle.
#[test]
fn one_holder_keeps_the_job_and_without_any_everything_ends() {
    for first in ["owner", "host", "both"] {
        let name = unused_name();
        let mut owner = start_holder(&name, "create");
        let mut host = start_holder(&name, "open");
        let mut processes = vec![
            start_process(&mut host, "family"),
            start_process(&mut host, "suspended"),
        ];
        // `cmd.exe` started another program, which nobody recorded.
        assert!(wait_until(LIMIT, || !children(&processes[0]).is_empty()));
        let grandchildren = children(&processes[0]);
        processes.extend(grandchildren);

        match first {
            "owner" => owner.child.kill().unwrap(),
            "host" => host.child.kill().unwrap(),
            _ => {}
        }
        if first != "both" {
            std::thread::sleep(Duration::from_millis(200));
            assert!(processes.iter().all(|one| !one.has_ended().unwrap()));
            assert!(Job::open(&name).unwrap().is_some());
        }
        drop((owner, host));
        assert!(all_end(&processes), "{first}");
        assert!(wait_until(LIMIT, || Job::open(&name).unwrap().is_none()));
    }
}

/// The editor ends the host at any moment, by closing the job in which it has it. Whatever the host
/// was doing, the process that it made is in the job of the adapter, where the owner finds it.
#[test]
fn a_host_that_is_ended_while_it_starts_processes_leaves_none_outside() {
    let _quiet = quiet();
    let mut left = 0;
    for round in 0..24_u64 {
        let name = unused_name();
        let job = Job::create(&name).unwrap();
        let mut host = start_holder(&name, "open");
        let editor = editor_job(KILL | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK);
        assign(&editor, &host.child);
        let process = held(&host.child);
        host.tell("forever");
        host.expect("starting");
        assert!(wait_until(LIMIT, || counts(&job).0 > 1));
        std::thread::sleep(Duration::from_micros(round * 379 % 5000));
        drop(editor);
        assert!(process.wait(LIMIT).unwrap());

        let children = children(&process);
        for child in &children {
            if job.contains(child).unwrap() {
                left += usize::from(!child.has_ended().unwrap());
                continue;
            }
            // Made while the host was being ended. The system stops such a process before it runs,
            // and it is in no job, but it can take a moment to be gone.
            assert!(child.wait(LIMIT).unwrap(), "{child:?}");
            let stopped = STATUS_THREAD_IS_TERMINATING as u32;
            assert_eq!(child.exit_code().unwrap(), Some(stopped), "{child:?}");
        }
        assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
        assert!(children.iter().all(|child| child.has_ended().unwrap()));
    }
    if left == 0 {
        eprintln!("not observed: no host was ended while a process that it had made was there");
    }
}

/// With and without the limit that keeps the children of the editor's processes out of its job.
#[test]
fn a_job_works_for_a_host_in_the_job_of_an_editor() {
    let _quiet = quiet();
    for editor_limits in [KILL | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, KILL, 0] {
        let is_apart = editor_limits & JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK != 0;
        let name = unused_name();
        let job = Job::create(&name).unwrap();
        let editor = editor_job(editor_limits);
        let mut host = start_holder(&name, "open");
        assign(&editor, &host.child);
        let process = start_process(&mut host, "family");
        assert!(job.contains(&process).unwrap());
        assert_eq!(editor.contains(&process).unwrap(), !is_apart);
        assert!(!job.contains(&held(&host.child)).unwrap());

        drop(editor);
        if editor_limits != 0 {
            host.child.wait().unwrap();
            let limit = if is_apart {
                Duration::from_millis(200)
            } else {
                LIMIT
            };
            assert_eq!(process.wait(limit).unwrap(), !is_apart);
        }
        assert_eq!(job.end(&alone, LIMIT), Ending::Confirmed);
        assert!(process.has_ended().unwrap());
    }
}
