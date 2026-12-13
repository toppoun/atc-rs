//! DBG1-WC-3A (Windows): what the completion port of a job reports, how a job counts its processes,
//! what a token tells about the rights of a process, and what NtQuerySystemInformation gives for
//! processes that cannot be opened. Investigation material only; not product code, and not part of
//! any build or test.
//!
//! Copy this file to `src/main.rs` of an empty package outside the repository, with
//!
//!   [dependencies]
//!   windows-sys = { version = "0.61.2", features = ["Win32_Foundation", "Win32_Security",
//!     "Win32_System_Diagnostics_ToolHelp", "Win32_System_JobObjects", "Win32_System_IO",
//!     "Win32_System_Threading", "Win32_System_SystemServices", "Win32_System_Pipes", "Win32_System_ProcessStatus"] }
//!
//! and run `cargo run --release -- <scenario>` from PowerShell. The program puts itself into a
//! kill-on-close job first, so nothing is left when it is stopped, and it ends only processes that
//! it started. It opens other processes only to look at them.
//!
//!   port <rounds> <tree|chain|idle> [busy threads] [highest]  messages of the port against the
//!                        counts of the job; with busy threads in this process, and the reader of
//!                        the port at the highest priority
//!   hold <n> <rounds>    what holding n processes that have ended costs the system
//!   suspended <n>        the opener at a message, for processes that surely exist (held, suspended)
//!   seal                 how a start that the seal refuses is counted and reported
//!   teardown <rounds>    exit messages and "no active process" against the end of the process
//!   restrict <rounds>    a child that takes the rights of its owner away at once
//!   nested <rounds>      a member that puts its child into a job of its own
//!   token                the token of this process, and a copy at low integrity that looks back
//!   ntqsi                start times without a handle, and which processes cannot be opened
#![allow(clippy::all)]
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::{self, BufRead, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::IO::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
fn err() -> i32 { io::Error::last_os_error().raw_os_error().unwrap() }
fn ms(d: Duration) -> f64 { (d.as_secs_f64() * 1e5).round() / 100.0 }
fn unix() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 }
fn me() -> String { std::env::current_exe().unwrap().to_str().unwrap().into() }
fn spread(mut v: Vec<f64>) -> String { if v.is_empty() { return "-".into() } v.sort_by(f64::total_cmp); format!("min {} / median {} / max {} (n={})", v[0], v[v.len() / 2], v[v.len() - 1], v.len()) }
const KILL: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
const QS: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
const READ_CONTROL: u32 = 0x0002_0000;

struct Job(OwnedHandle);
impl Job {
    fn create(name: Option<&str>, flags: u32, sa: *const SECURITY_ATTRIBUTES) -> Result<Job, i32> {
        let n = name.map(w);
        unsafe {
            let h = CreateJobObjectW(sa, n.as_ref().map_or(null(), |n| n.as_ptr()));
            if h.is_null() { return Err(err()) }
            let j = Job(OwnedHandle::from_raw_handle(h));
            if flags != 0 { assert_ne!(j.limits(flags, 0), 0, "{}", err()); }
            Ok(j)
        }
    }
    fn new() -> Job { Job::create(None, KILL, null()).unwrap() }
    fn limits(&self, flags: u32, active: u32) -> i32 {
        let mut l = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        l.BasicLimitInformation.LimitFlags = flags;
        l.BasicLimitInformation.ActiveProcessLimit = active;
        unsafe { SetInformationJobObject(self.0.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const l).cast(), size_of_val(&l) as u32) }
    }
    fn has(&self, p: HANDLE) -> Result<bool, i32> { has(self.0.as_raw_handle(), p) }
    /// (total, active, terminated because of a limit)
    fn acc(&self) -> (u32, u32, u32) {
        let mut a = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        assert_ne!(unsafe { QueryInformationJobObject(self.0.as_raw_handle(), JobObjectBasicAccountingInformation, (&raw mut a).cast(), size_of_val(&a) as u32, null_mut()) }, 0);
        (a.TotalProcesses, a.ActiveProcesses, a.TotalTerminatedProcesses)
    }
    fn kill(&self) { assert_ne!(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) }, 0); }
    fn assign(&self, p: HANDLE) { assert_ne!(unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), p) }, 0, "{}", err()); }
}
fn has(job: HANDLE, p: HANDLE) -> Result<bool, i32> {
    let mut r = 0;
    if unsafe { IsProcessInJob(p, job, &mut r) } == 0 { Err(err()) } else { Ok(r != 0) }
}
fn open(pid: u32, access: u32) -> Result<OwnedHandle, i32> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    if h.is_null() { Err(err()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(h) }) }
}
fn ended(h: &OwnedHandle) -> bool { unsafe { WaitForSingleObject(h.as_raw_handle(), 0) == WAIT_OBJECT_0 } }
fn wait(h: &OwnedHandle, ms: u32) -> bool { unsafe { WaitForSingleObject(h.as_raw_handle(), ms) == WAIT_OBJECT_0 } }
fn created(h: HANDLE) -> u64 {
    let [mut a, mut b, mut c, mut d] = [FILETIME::default(); 4];
    assert_ne!(unsafe { GetProcessTimes(h, &mut a, &mut b, &mut c, &mut d) }, 0);
    (a.dwHighDateTime as u64) << 32 | a.dwLowDateTime as u64
}

struct Made { p: OwnedHandle, t: OwnedHandle, pid: u32 }
impl Made { fn resume(&self) { assert_eq!(unsafe { ResumeThread(self.t.as_raw_handle()) }, 1); } }
/// In `jobs` from its creation, suspended if `suspended`.
fn spawn(exe: &str, line: &str, jobs: &[HANDLE], suspended: bool) -> Result<Made, i32> {
    unsafe {
        let mut size = 0;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        let mut buf = vec![0u64; size.div_ceil(8)];
        let list = buf.as_mut_ptr().cast();
        assert_ne!(InitializeProcThreadAttributeList(list, 1, 0, &mut size), 0);
        if !jobs.is_empty() && UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, jobs.as_ptr().cast(), size_of_val(jobs), null_mut(), null()) == 0 { return Err(err()); }
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.lpAttributeList = list;
        let mut pi = PROCESS_INFORMATION::default();
        let mut l = w(&format!("\"{exe}\" {line}"));
        let ok = CreateProcessW(w(exe).as_ptr(), l.as_mut_ptr(), null(), null(), 0, EXTENDED_STARTUPINFO_PRESENT | if suspended { CREATE_SUSPENDED } else { 0 }, null(), null(), &raw const si.StartupInfo, &mut pi);
        let e = err();
        DeleteProcThreadAttributeList(list);
        if ok == 0 { return Err(e); }
        Ok(Made { p: OwnedHandle::from_raw_handle(pi.hProcess), t: OwnedHandle::from_raw_handle(pi.hThread), pid: pi.dwProcessId })
    }
}
fn quiet(exe: &str, args: &[&str]) -> Command { let mut c = Command::new(exe); c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()); c }

// --- the completion port and a ledger of the members ----------------------------------------------

const NEW: u32 = 6; const EXIT: u32 = 7; const ABNORMAL: u32 = 8; const ZERO: u32 = 4; const LIMIT: u32 = 3;

struct Port(OwnedHandle);
impl Port {
    fn attach(job: &Job) -> Port {
        let p = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) };
        assert!(!p.is_null());
        let port = Port(unsafe { OwnedHandle::from_raw_handle(p) });
        let info = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: 1 as _, CompletionPort: port.0.as_raw_handle() };
        assert_ne!(unsafe { SetInformationJobObject(job.0.as_raw_handle(), JobObjectAssociateCompletionPortInformation, (&raw const info).cast(), size_of_val(&info) as u32) }, 0, "{}", err());
        port
    }
    fn next(&self, ms: u32) -> Option<(u32, u32)> {
        let (mut n, mut key, mut ov) = (0u32, 0usize, null_mut());
        if unsafe { GetQueuedCompletionStatus(self.0.as_raw_handle(), &mut n, &mut key, &mut ov, ms) } == 0 { return None }
        Some((n, ov as usize as u32))
    }
}

/// What an owner that holds the port would know. Every new member is opened at its message.
#[derive(Default)]
struct Ledger {
    new: u32, exit: u32, abnormal: u32, zero: u32, limit: u32, other: Vec<u32>,
    /// Opened at the message, and in the job.
    member: u32,
    /// Opened, but not in the job: its number belongs to another process already.
    reused: u32,
    /// No process has the number (87) when the message is taken.
    gone: u32,
    denied: u32,
    failed: Vec<i32>,
    duplicate: u32,
    exit_before_end: u32, exit_after_end: u32, exit_not_held: u32, exit_before_new: u32,
    zero_with_running: u32,
    held: HashMap<u32, OwnedHandle>,
    seen: HashSet<u32>,
    /// pid -> classification at the message
    class: HashMap<u32, &'static str>,
}
fn drain(port: Arc<Port>, job: usize, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<Ledger> { drain_at(port, job, stop, false) }
fn drain_at(port: Arc<Port>, job: usize, stop: Arc<AtomicBool>, highest: bool) -> std::thread::JoinHandle<Ledger> {
    std::thread::spawn(move || {
        if highest { unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) }; }
        let job = job as HANDLE;
        let mut l = Ledger::default();
        let mut quiet_since = None;
        loop {
            match port.next(20) {
                Some((msg, pid)) => {
                    quiet_since = None;
                    match msg {
                        NEW => {
                            l.new += 1;
                            if !l.seen.insert(pid) && l.held.contains_key(&pid) { l.duplicate += 1; continue }
                            let c = match open(pid, QS) {
                                Ok(h) => match has(job, h.as_raw_handle()) {
                                    Ok(true) => { l.member += 1; l.held.insert(pid, h); "member" }
                                    Ok(false) => { l.reused += 1; "reused" }
                                    Err(e) => { l.failed.push(e); "failed" }
                                },
                                Err(87) => { l.gone += 1; "gone" }
                                Err(5) => { l.denied += 1; "denied" }
                                Err(e) => { l.failed.push(e); "failed" }
                            };
                            l.class.insert(pid, c);
                        }
                        EXIT | ABNORMAL => {
                            if msg == EXIT { l.exit += 1 } else { l.abnormal += 1 }
                            match l.held.get(&pid) {
                                Some(h) => if ended(h) { l.exit_after_end += 1 } else { l.exit_before_end += 1 },
                                None if !l.seen.contains(&pid) => l.exit_before_new += 1,
                                None => l.exit_not_held += 1,
                            }
                        }
                        ZERO => { l.zero += 1; if l.held.values().any(|h| !ended(h)) { l.zero_with_running += 1 } }
                        LIMIT => l.limit += 1,
                        x => l.other.push(x),
                    }
                }
                None => {
                    if stop.load(Ordering::SeqCst) {
                        let q = *quiet_since.get_or_insert_with(Instant::now);
                        if q.elapsed() > Duration::from_millis(300) { return l }
                    }
                }
            }
        }
    })
}

mod a {
use crate::*;

/// Members that start short children (tree), an endless chain (chain), or nothing (idle). The job is
/// sealed while they still start more, then ended. Does every member that joined have a message, and
/// does the opener account for all of them?
pub fn port(rounds: u32, pattern: &str, busy: u32, highest: bool) {
    let exe = me();
    let spin = Arc::new(AtomicBool::new(true));
    let spinners: Vec<_> = (0..busy).map(|_| { let s = spin.clone(); std::thread::spawn(move || { let mut x = 0u64; while s.load(Ordering::Relaxed) { x = x.wrapping_add(1); std::hint::black_box(x); } }) }).collect();
    let mut sums: HashMap<&str, i64> = HashMap::new();
    let mut mismatch_rounds = vec![];
    let mut times = vec![];
    for round in 0..rounds {
        let job = Job::new();
        let port = Arc::new(Port::attach(&job));
        let stop = Arc::new(AtomicBool::new(false));
        let t = drain_at(port.clone(), job.0.as_raw_handle() as usize, stop.clone(), highest);
        let line = match pattern {
            "tree" => format!("tree {} 4 \"{exe}\"", unix() + 300),
            "chain" => format!("chain {} \"{exe}\"", unix() + 300),
            _ => "sleep".into(),
        };
        let root = spawn(&exe, &line, &[job.0.as_raw_handle()], true).unwrap();
        root.resume();
        std::thread::sleep(Duration::from_millis(if pattern == "idle" { 50 } else { 200 }));
        let started = Instant::now();
        assert_ne!(job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0), 0);
        std::thread::sleep(Duration::from_millis(30));
        let sealed = job.acc();
        job.kill();
        wait(&root.p, 5000);
        let mut waited = 0;
        while job.acc().1 != 0 && waited < 500 { std::thread::sleep(Duration::from_millis(2)); waited += 1; }
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        let l = t.join().unwrap();
        let (total, active, term) = job.acc();
        let held_ended = l.held.values().filter(|h| wait(h, 5000)).count() as u32;
        times.push(ms(started.elapsed()));
        let accounted = held_ended + l.gone + l.reused;
        // What the job counted that the ledger does not account for. A start that the seal refused
        // is not counted (see `seal`); it has a message of its own.
        let unexplained = total as i64 - accounted as i64;
        for (k, v) in [("total", total as i64), ("new", l.new as i64), ("member", l.member as i64), ("reused", l.reused as i64), ("gone", l.gone as i64), ("denied", l.denied as i64), ("failed", l.failed.len() as i64), ("limit", l.limit as i64), ("terminated", term as i64), ("exit", l.exit as i64), ("abnormal", l.abnormal as i64), ("zero", l.zero as i64), ("exit_before_end", l.exit_before_end as i64), ("exit_after_end", l.exit_after_end as i64), ("exit_before_new", l.exit_before_new as i64), ("exit_not_held", l.exit_not_held as i64), ("zero_with_running", l.zero_with_running as i64), ("duplicate", l.duplicate as i64), ("held_not_ended", (l.held.len() as u32 - held_ended) as i64), ("total_minus_new", total as i64 - l.new as i64)] {
            *sums.entry(k).or_default() += v;
        }
        if unexplained != 0 || l.new != total || active != 0 {
            mismatch_rounds.push(format!("round {round}: total {total} (at the seal {sealed:?}) new {} limit {} terminated {term} accounted {accounted} active {active} failed {:?} other {:?}", l.new, l.limit, l.failed, l.other));
        }
    }
    spin.store(false, Ordering::Relaxed); for s in spinners { let _ = s.join(); }
    let mut keys: Vec<_> = sums.into_iter().collect(); keys.sort();
    println!("port {pattern}, {rounds} rounds, {busy} busy threads, reader at the highest priority {highest}. sums: {keys:?}");
    println!("  seal .. all ended, ms: {}", spread(times));
    println!("  rounds where the counts do not match: {}", mismatch_rounds.len());
    for m in mismatch_rounds.iter().take(10) { println!("    {m}"); }
}

/// Holds n processes of a job after they have ended, as a ledger does until its proof, and asks the
/// system what that costs: kernel memory, commit, handles. Each round compares the time in which
/// they are held with the time after they are let go.
pub fn hold(n: u32, rounds: u32) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
    fn perf() -> PERFORMANCE_INFORMATION {
        let mut p = PERFORMANCE_INFORMATION { cb: size_of::<PERFORMANCE_INFORMATION>() as u32, ..Default::default() };
        assert_ne!(unsafe { K32GetPerformanceInfo(&mut p, p.cb) }, 0);
        p
    }
    let exe = me();
    for _ in 0..rounds {
        let job = Job::new();
        let t0 = Instant::now();
        let held: Vec<OwnedHandle> = (0..n).map(|_| { let m = spawn(&exe, "exit 0", &[job.0.as_raw_handle()], true).unwrap(); m.resume(); m.p }).collect();
        let started = t0.elapsed();
        assert!(held.iter().all(|p| wait(p, 30_000)));
        std::thread::sleep(Duration::from_millis(500));
        let a = perf();
        drop(held);
        std::thread::sleep(Duration::from_millis(1000));
        let b = perf();
        let page = a.PageSize as f64;
        let per = |x: usize, y: usize| (x as f64 - y as f64) * page / n as f64;
        println!("hold {n}: started in {} ms; per held process: nonpaged {:.0} B, paged {:.0} B, commit {:.0} B, kernel total {:.0} B; system handles {} -> {}, processes {} -> {}", ms(started), per(a.KernelNonpaged, b.KernelNonpaged), per(a.KernelPaged, b.KernelPaged), per(a.CommitTotal, b.CommitTotal), per(a.KernelTotal, b.KernelTotal), a.HandleCount, b.HandleCount, a.ProcessCount, b.ProcessCount);
    }
}
/// Processes that surely exist when their message is taken: this program holds them, suspended.
pub fn suspended(n: u32) {
    let exe = me();
    let job = Job::new();
    let port = Arc::new(Port::attach(&job));
    let stop = Arc::new(AtomicBool::new(false));
    let t = drain(port.clone(), job.0.as_raw_handle() as usize, stop.clone());
    let made: Vec<Made> = (0..n).map(|_| spawn(&exe, "sleep", &[job.0.as_raw_handle()], true).unwrap()).collect();
    std::thread::sleep(Duration::from_millis(300));
    stop.store(true, Ordering::SeqCst);
    let l = t.join().unwrap();
    let mut classes: HashMap<&str, u32> = HashMap::new();
    for m in &made { *classes.entry(l.class.get(&m.pid).copied().unwrap_or("no message")).or_default() += 1; }
    println!("suspended {n}: classes at the message {classes:?}; total {:?}; new {}", job.acc(), l.new);
    job.kill();
    for m in &made { wait(&m.p, 5000); }
}

/// A member asks to start children after the seal.
pub fn seal() {
    let exe = me();
    for (what, before_seal) in [("start after the seal", false), ("start before the seal (control)", true)] {
        let job = Job::new();
        let port = Arc::new(Port::attach(&job));
        let stop = Arc::new(AtomicBool::new(false));
        let t = drain(port.clone(), job.0.as_raw_handle() as usize, stop.clone());
        let mut root = Command::new(&exe).arg("spawnn").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        job.assign(root.as_raw_handle());
        std::thread::sleep(Duration::from_millis(100));
        let a0 = job.acc();
        if !before_seal { assert_ne!(job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0), 0); }
        writeln!(root.stdin.as_mut().unwrap(), "go").unwrap();
        let mut out = String::new();
        io::BufReader::new(root.stdout.as_mut().unwrap()).read_line(&mut out).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let a1 = job.acc();
        job.kill();
        let _ = root.wait();
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::SeqCst);
        let l = t.join().unwrap();
        println!("{what}: member says {:?}; (total, active, terminated) before {a0:?} after {a1:?} final {:?}; messages new {} limit {} exit {} abnormal {} zero {} other {:?}", out.trim(), job.acc(), l.new, l.limit, l.exit, l.abnormal, l.zero, l.other);
    }
}

/// A member with a million handles takes a while to end. When do its exit message and the message
/// that no process is active arrive, against the moment at which its handle is signaled?
pub fn teardown(rounds: u32) {
    let exe = me();
    let (mut zero_before, mut zero_after, mut active0_running) = (0, 0, 0);
    let mut leads = vec![];
    for _ in 0..rounds {
        let job = Job::new();
        let port = Port::attach(&job);
        let mut root = Command::new(&exe).args(["handles", "1000000"]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
        job.assign(root.as_raw_handle());
        let mut s = String::new();
        io::BufReader::new(root.stdout.as_mut().unwrap()).read_line(&mut s).unwrap();
        let held = Arc::new(open(root.id(), QS).unwrap());
        while port.next(0).is_some() {}
        let t0 = Instant::now();
        let h2 = held.clone();
        let waiter = std::thread::spawn(move || { assert!(wait(&h2, 10_000)); t0.elapsed() });
        job.kill();
        let (active_now, running_now) = (job.acc().1, !ended(&held));
        if active_now == 0 && running_now { active0_running += 1 }
        let mut msgs = vec![];
        let mut zero = None;
        while let Some((msg, _)) = port.next(1500) {
            let now = t0.elapsed();
            if msg == ZERO && zero.is_none() { zero = Some((now, ended(&held))) }
            msgs.push(msg);
        }
        let signaled = waiter.join().unwrap();
        match zero { Some((_, false)) => zero_before += 1, Some((_, true)) => zero_after += 1, None => {} }
        if let Some((z, _)) = zero { leads.push(ms(signaled) - ms(z)); }
        println!("  right after TerminateJobObject: active {active_now}, the member still runs {running_now}; messages {msgs:?}; no active process at {:?} ms (signaled then: {:?}); signaled at {} ms", zero.map(|z| ms(z.0)), zero.map(|z| z.1), ms(signaled));
        let _ = root.wait();
    }
    println!("teardown {rounds}: active 0 while the member ran {active0_running}; 'no active process' before the signal {zero_before}, after {zero_after}; ms from that message to the signal: {}", spread(leads));
}
/// A member puts its child into a job of its own (nested in this one). Does this port hear of it,
/// and does this job count it?
pub fn nested(rounds: u32) {
    let exe = me();
    let mut lines = HashMap::new();
    for _ in 0..rounds {
        let job = Job::new();
        let port = Arc::new(Port::attach(&job));
        let stop = Arc::new(AtomicBool::new(false));
        let t = drain(port.clone(), job.0.as_raw_handle() as usize, stop.clone());
        let root = spawn(&exe, &format!("nest \"{exe}\""), &[job.0.as_raw_handle()], true).unwrap();
        root.resume();
        std::thread::sleep(Duration::from_millis(400));
        let (total, active, _) = job.acc();
        stop.store(true, Ordering::SeqCst);
        let l = t.join().unwrap();
        job.kill();
        let ended_all = l.held.values().all(|h| wait(h, 5000));
        *lines.entry(format!("total {total} active {active}; new {} member {} gone {} reused {} denied {}; held all ended after the job {ended_all}", l.new, l.member, l.gone, l.reused, l.denied)).or_insert(0) += 1;
        wait(&root.p, 5000);
    }
    println!("nested {rounds}: {lines:?}");
}
/// A child that takes the rights of its owner away at once. The opener at its message gets it or
/// not; either is safe for a ledger, and a handle that it got still waits.
pub fn restrict(rounds: u32) {
    let exe = me();
    let mut classes: HashMap<&str, u32> = HashMap::new();
    let (mut fresh_denied, mut control_denied, mut waits) = (0, 0, 0);
    for _ in 0..rounds {
        let job = Job::new();
        let port = Arc::new(Port::attach(&job));
        let stop = Arc::new(AtomicBool::new(false));
        let t = drain(port.clone(), job.0.as_raw_handle() as usize, stop.clone());
        let root = spawn(&exe, &format!("spawnrestrict \"{exe}\""), &[job.0.as_raw_handle()], true).unwrap();
        root.resume();
        std::thread::sleep(Duration::from_millis(400));
        stop.store(true, Ordering::SeqCst);
        let l = t.join().unwrap();
        let child: Vec<u32> = l.class.keys().copied().filter(|&p| p != root.pid).collect();
        for pid in &child {
            *classes.entry(l.class[pid]).or_default() += 1;
            fresh_denied += open(*pid, PROCESS_QUERY_LIMITED_INFORMATION).is_err() as u32;
            control_denied += open(*pid, READ_CONTROL).is_err() as u32;
        }
        job.kill();
        for (pid, h) in &l.held { if *pid != root.pid { waits += wait(h, 5000) as u32 } }
        wait(&root.p, 5000);
    }
    println!("restrict {rounds}: the child at its message {classes:?}; later opens denied: query {fresh_denied}, READ_CONTROL {control_denied}; held handles of children that ended after the job did: {waits}");
}

// --- tokens ---------------------------------------------------------------------------------------

fn info(token: HANDLE, class: i32) -> Result<Vec<u64>, i32> {
    let mut size = 0;
    unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut size) };
    let mut b = vec![0u64; (size as usize).div_ceil(8).max(1)];
    // Some classes take only their exact size.
    if unsafe { GetTokenInformation(token, class, b.as_mut_ptr().cast(), size, &mut size) } == 0 { return Err(err()) }
    Ok(b)
}
fn sid(p: *const c_void) -> String {
    if p.is_null() { return "-".into() }
    let n = unsafe { GetLengthSid(p as _) } as usize;
    let b = unsafe { std::slice::from_raw_parts(p as *const u8, n) };
    let auth = b[2..8].iter().fold(0u64, |v, &x| v << 8 | x as u64);
    let subs: String = b[8..].chunks_exact(4).map(|c| format!("-{}", u32::from_le_bytes(c.try_into().unwrap()))).collect();
    let s = format!("S-{}-{auth}{subs}", b[0]);
    match s.as_str() { "S-1-5-32-544" => "Administrators".into(), "S-1-5-18" => "SYSTEM".into(), "S-1-3-4" => "OWNER RIGHTS".into(), _ if s.starts_with("S-1-5-5-") => format!("logon {s}"), _ if s.starts_with("S-1-5-21-") => "user".into(), _ => s }
}
fn dword(token: HANDLE, class: i32) -> String { info(token, class).map(|b| (b[0] as u32).to_string()).unwrap_or_else(|e| format!("error {e}")) }
fn acl(p: *const u8) -> String {
    if p.is_null() { return "none".into() }
    let count = unsafe { *(p.add(4) as *const u16) } as usize;
    let mut at = 8usize; let mut v = vec![];
    for _ in 0..count {
        let kind = unsafe { *p.add(at) }; let size = unsafe { *(p.add(at + 2) as *const u16) } as usize;
        let mask = unsafe { *(p.add(at + 4) as *const u32) };
        v.push(format!("{}{}:{mask:#x}", if kind == 0 { "" } else { "type?" }, sid(unsafe { p.add(at + 8) } as _)));
        at += size;
    }
    v.join(", ")
}
pub fn profile(who: &str, token: HANDLE) {
    let user = info(token, 1).map(|b| sid(unsafe { (*(b.as_ptr() as *const TOKEN_USER)).User.Sid } as _)).unwrap_or_else(|e| format!("error {e}"));
    let owner = info(token, 4).map(|b| sid(unsafe { (*(b.as_ptr() as *const TOKEN_OWNER)).Owner } as _)).unwrap_or_else(|e| format!("error {e}"));
    let il = info(token, 25).map(|b| sid(unsafe { (*(b.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid } as _)).unwrap_or_else(|e| format!("error {e}"));
    let logon = info(token, 28).map(|b| { let g = b.as_ptr() as *const TOKEN_GROUPS; if unsafe { (*g).GroupCount } == 0 { "none".into() } else { sid(unsafe { (*g).Groups[0].Sid } as _) } }).unwrap_or_else(|e| format!("error {e}"));
    let dacl = info(token, 6).map(|b| acl(unsafe { (*(b.as_ptr() as *const TOKEN_DEFAULT_DACL)).DefaultDacl } as _)).unwrap_or_else(|e| format!("error {e}"));
    let restricted = unsafe { IsTokenRestricted(token) } != 0;
    let linked = match info(token, 19) { Ok(_) => "readable".to_string(), Err(e) => format!("error {e}") };
    println!("{who}: user {user}; default owner {owner}; integrity {il}; elevation type {} (1 default, 2 full, 3 limited); elevated {}; restricted {restricted}; app container {}; session {}; logon {logon}; linked token {linked}\n{who}: default DACL of what it makes: {dacl}", dword(token, 18), dword(token, 20), dword(token, 29), dword(token, 12));
}
fn own_token() -> OwnedHandle {
    let mut t = null_mut();
    assert_ne!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY, &mut t) }, 0);
    unsafe { OwnedHandle::from_raw_handle(t) }
}
fn owner_of(h: HANDLE) -> String {
    let mut b = vec![0u64; 64]; let mut n = 0;
    if unsafe { GetKernelObjectSecurity(h, OWNER_SECURITY_INFORMATION, b.as_mut_ptr().cast(), 512, &mut n) } == 0 { return format!("error {}", err()) }
    let p = b.as_ptr() as *const u8;
    let off = unsafe { *(p.add(4) as *const u32) } as usize;
    sid(unsafe { p.add(off) } as _)
}
fn res<T, E: std::fmt::Debug>(r: Result<T, E>) -> String { match r { Ok(_) => "ok".into(), Err(e) => format!("error {e:?}") } }
/// "only this user": owner and a protected DACL with one entry, like the product makes for a job.
fn only_user_sd() -> Vec<u8> {
    let t = own_token();
    let b = info(t.as_raw_handle(), 1).unwrap();
    let p = unsafe { (*(b.as_ptr() as *const TOKEN_USER)).User.Sid } as *const u8;
    let user = unsafe { std::slice::from_raw_parts(p, GetLengthSid(p as _) as usize) }.to_vec();
    let ace = 8 + user.len(); let list = 8 + ace;
    let mut d = vec![1u8, 0]; d.extend(((SE_DACL_PRESENT | SE_DACL_PROTECTED | SE_SELF_RELATIVE) as u16).to_le_bytes());
    for off in [20u32, 0, 0, 20 + user.len() as u32] { d.extend(off.to_le_bytes()); }
    d.extend(&user);
    d.extend([2u8, 0]); d.extend((list as u16).to_le_bytes()); d.extend(1u16.to_le_bytes()); d.extend([0u8, 0]);
    d.extend([0u8, 0]); d.extend((ace as u16).to_le_bytes()); d.extend(GENERIC_ALL.to_le_bytes()); d.extend(&user);
    d
}
pub fn token() {
    let t = own_token();
    profile("this process", t.as_raw_handle());
    // A job like the one of the product, which the copy at low integrity then tries to use.
    let name = format!("Local\\atc-wc3-probe-{}-{}", std::process::id(), unix());
    let sd = only_user_sd();
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.as_ptr() as _, bInheritHandle: 0 };
    let job = Job::create(Some(&name), KILL, &sa).unwrap();
    println!("this process: the job's owner {}", owner_of(job.0.as_raw_handle()));
    // A copy of the token at low integrity, as Microsoft's sample for low integrity does it.
    let mut low = null_mut();
    assert_ne!(unsafe { DuplicateTokenEx(t.as_raw_handle(), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY, null(), SecurityImpersonation, TokenPrimary, &mut low) }, 0);
    let low = unsafe { OwnedHandle::from_raw_handle(low) };
    let mut s = [1u8, 1, 0, 0, 0, 0, 0, 16, 0, 0x10, 0, 0];
    let tml = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: s.as_mut_ptr() as _, Attributes: 0x20 } };
    assert_ne!(unsafe { SetTokenInformation(low.as_raw_handle(), TokenIntegrityLevel, (&raw const tml).cast(), (size_of_val(&tml) + s.len()) as u32) }, 0, "{}", err());
    // Its output comes through an inherited pipe: it may not write to files of this integrity.
    let (mut r, mut wr) = (null_mut(), null_mut());
    let psa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    assert_ne!(unsafe { windows_sys::Win32::System::Pipes::CreatePipe(&mut r, &mut wr, &psa, 0) }, 0);
    unsafe { SetHandleInformation(r, HANDLE_FLAG_INHERIT, 0) };
    let mut si = STARTUPINFOW::default();
    si.cb = size_of::<STARTUPINFOW>() as u32; si.dwFlags = STARTF_USESTDHANDLES; si.hStdOutput = wr; si.hStdError = wr;
    let mut pi = PROCESS_INFORMATION::default();
    let exe = me();
    let mut line = w(&format!("\"{exe}\" lowprobe {} {name}", std::process::id()));
    let ok = unsafe { CreateProcessAsUserW(low.as_raw_handle(), w(&exe).as_ptr(), line.as_mut_ptr(), null(), null(), 1, 0, null(), null(), &si, &mut pi) };
    let e = err();
    unsafe { CloseHandle(wr) };
    let mut out = String::new();
    let mut rf = unsafe { std::fs::File::from_raw_handle(r) };
    if ok == 0 { println!("CreateProcessAsUserW at low integrity: error {e}"); return }
    let child = unsafe { OwnedHandle::from_raw_handle(pi.hProcess) }; unsafe { CloseHandle(pi.hThread) };
    // Looking down at it.
    let q = open(pi.dwProcessId, QS);
    let c = open(pi.dwProcessId, READ_CONTROL);
    let owner = c.as_ref().map(|h| owner_of(h.as_raw_handle())).unwrap_or_else(|e| format!("error {e}"));
    let tok = q.as_ref().map_err(|e| *e).and_then(|h| { let mut t = null_mut(); if unsafe { OpenProcessToken(h.as_raw_handle(), TOKEN_QUERY, &mut t) } == 0 { Err(err()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(t) }) } });
    println!("this process -> low child: query+synchronize {}; READ_CONTROL {} (owner {owner}); its token {}", res(q.as_ref().map(|_| ())), res(c.as_ref().map(|_| ())), res(tok.as_ref().map(|_| ())));
    if let Ok(tk) = &tok { profile("  its token, read from here", tk.as_raw_handle()); }
    rf.read_to_string(&mut out).unwrap();
    wait(&child, 10_000);
    for l in out.lines() { println!("  low: {l}"); }
}
pub fn lowprobe(parent: u32, name: &str) {
    let t = own_token();
    profile("low", t.as_raw_handle());
    let q = open(parent, QS);
    let c = open(parent, READ_CONTROL);
    let full = open(parent, PROCESS_QUERY_INFORMATION);
    let owner = c.as_ref().map(|h| owner_of(h.as_raw_handle())).unwrap_or_else(|e| format!("error {e}"));
    let tok = q.as_ref().map_err(|e| *e).and_then(|h| { let mut t = null_mut(); if unsafe { OpenProcessToken(h.as_raw_handle(), TOKEN_QUERY, &mut t) } == 0 { Err(err()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(t) }) } });
    println!("low -> medium parent: query+synchronize {}; READ_CONTROL {} (owner {owner}); query information {}; its token {}", res(q.as_ref().map(|_| ())), res(c.as_ref().map(|_| ())), res(full.as_ref().map(|_| ())), res(tok.as_ref().map(|_| ())));
    let oj = |access: u32| { let h = unsafe { OpenJobObjectW(access, 0, w(name).as_ptr()) }; if h.is_null() { Err(err()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(h) }) } };
    let host = oj(15); let query = oj(4); let assign = oj(1);
    println!("low -> the job of the medium owner: as a host (assign|set|query|terminate) {}; query only {}; assign only {}", res(host.as_ref().map(|_| ())), res(query.as_ref().map(|_| ())), res(assign.as_ref().map(|_| ())));
    if let (Ok(j), Ok(p)) = (&query, &q) { println!("low: IsProcessInJob(parent, job) {:?}", has(j.as_raw_handle(), p.as_raw_handle())); }
    let mine = Job::create(Some(&format!("Local\\atc-wc3-low-{}", std::process::id())), KILL, null());
    println!("low: a new job in Local\\ {}", res(mine.map(|_| ())));
}

// --- NtQuerySystemInformation ---------------------------------------------------------------------

/// (pid, parent, create time, session)
pub fn system_processes() -> Vec<(u32, u32, u64, u32)> {
    let mut size = 1 << 20;
    loop {
        let mut b = vec![0u64; size / 8];
        let mut need = 0;
        let s = unsafe { NtQuerySystemInformation(5, b.as_mut_ptr().cast(), (b.len() * 8) as u32, &mut need) };
        if s == 0xC000_0004u32 as i32 { size = (need as usize).max(size) * 2; continue }
        assert_eq!(s, 0, "{s:#x}");
        let p = b.as_ptr() as *const u8;
        let mut at = 0usize; let mut v = vec![];
        loop {
            unsafe {
                let next = *(p.add(at) as *const u32) as usize;
                let create = *(p.add(at + 0x20) as *const u64);
                let pid = *(p.add(at + 0x50) as *const usize) as u32;
                let parent = *(p.add(at + 0x58) as *const usize) as u32;
                let session = *(p.add(at + 0x64) as *const u32);
                v.push((pid, parent, create, session));
                if next == 0 { break }
                at += next;
            }
        }
        return v;
    }
}
pub fn ntqsi() {
    let now = { let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap(); 116_444_736_000_000_000u64 + n.as_nanos() as u64 / 100 };
    let mut tok = null_mut(); unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) };
    let session = info(tok, 12).unwrap()[0] as u32; unsafe { CloseHandle(tok) };
    let all = system_processes();
    let (mut same, mut differ, mut vanished) = (0, 0, 0);
    let mut unopenable: HashMap<String, u32> = HashMap::new();
    for &(pid, _, create, s) in &all {
        if pid == 0 { continue }
        match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
            Ok(h) => if created(h.as_raw_handle()) == create { same += 1 } else { differ += 1 },
            Err(87) => vanished += 1,
            Err(_) => {
                let age = (now.saturating_sub(create)) / 10_000_000;
                let when = if age < 600 { "<10 min" } else if age < 3600 { "<1 h" } else { "older" };
                let wher = if s == session { "this session" } else if s == 0 { "session 0" } else { "other session" };
                let owner = match open(pid, READ_CONTROL) { Ok(h) => format!("owner {}", owner_of(h.as_raw_handle())), Err(e) => format!("READ_CONTROL error {e}") };
                *unopenable.entry(format!("{wher}, {when}, {owner}")).or_default() += 1;
            }
        }
    }
    println!("ntqsi: {} processes; start time the same as GetProcessTimes {same}, different {differ}; gone meanwhile {vanished}", all.len());
    let mut u: Vec<_> = unopenable.into_iter().collect(); u.sort();
    println!("  cannot be opened to look at them ({} kinds):", u.len());
    for (k, n) in u { println!("    {n:4}  {k}"); }
    // Ended, but held: is it listed?
    let m = spawn(&me(), "exit 0", &[], false).unwrap();
    wait(&m.p, 5000);
    let listed = system_processes().iter().any(|x| x.0 == m.pid);
    let t = created(m.p.as_raw_handle());
    println!("  a process that has ended and is held by this one: listed {listed} (its start time {t})");
}
}

mod roles {
use crate::*;
pub fn restrict_self() {
    // OWNER RIGHTS gets nothing: also the owner loses READ_CONTROL and WRITE_DAC.
    let mut d = vec![1u8, 0, 4, 0x80]; d.extend([0u8; 12]); d.extend(20u32.to_le_bytes());
    d.extend([2u8, 0, 28, 0, 1, 0, 0, 0]); d.extend([0u8, 0, 20, 0]); d.extend(0u32.to_le_bytes()); d.extend([1u8, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0]);
    let ok = unsafe { SetKernelObjectSecurity(GetCurrentProcess(), DACL_SECURITY_INFORMATION, d.as_ptr() as _) };
    assert_ne!(ok, 0, "{}", err());
}
}

fn deadline(a: &str) -> u64 { a.parse().unwrap() }
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let g = |i: usize| a[i].as_str();
    match g(0) {
        "sleep" => std::thread::sleep(Duration::from_secs(40)),
        "exit" => std::process::exit(g(1).parse().unwrap()),
        "chain" => { if unix() < deadline(g(1)) { let _ = quiet(g(2), &["chain", g(1), g(2)]).spawn(); } }
        "tree" => {
            let end = deadline(g(1));
            let ts: Vec<_> = (0..g(2).parse::<u32>().unwrap()).map(|_| { let e = g(3).to_string(); std::thread::spawn(move || while unix() < end { let _ = quiet(&e, &["exit", "0"]).spawn(); }) }).collect();
            for t in ts { let _ = t.join(); }
            std::thread::sleep(Duration::from_secs(40));
        }
        "spawnn" => {
            let mut s = String::new(); io::stdin().read_line(&mut s).unwrap();
            let r: Vec<String> = (0..5).map(|_| match quiet(&me(), &["exit", "0"]).spawn() { Ok(_) => "ok".into(), Err(e) => format!("{}", e.raw_os_error().unwrap_or(-1)) }).collect();
            println!("{}", r.join(" ")); io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(40));
        }
        "handles" => {
            let e = unsafe { CreateEventW(null(), 1, 0, null()) };
            for _ in 0..g(1).parse::<u32>().unwrap() { let mut d = null_mut(); unsafe { DuplicateHandle(GetCurrentProcess(), e, GetCurrentProcess(), &mut d, 0, 0, DUPLICATE_SAME_ACCESS) }; }
            println!("ready"); io::stdout().flush().unwrap();
            std::thread::sleep(Duration::from_secs(40));
        }
        "spawnrestrict" => { let _c = quiet(g(1), &["restrictme"]).spawn().unwrap(); std::thread::sleep(Duration::from_secs(40)); }
        "nest" => { let inner = Job::new(); let _m = spawn(g(1), "sleep", &[inner.0.as_raw_handle()], false).unwrap(); std::thread::sleep(Duration::from_secs(40)); }
        "restrictme" => { roles::restrict_self(); std::thread::sleep(Duration::from_secs(40)); }
        "lowprobe" => a::lowprobe(g(1).parse().unwrap(), g(2)),
        x => {
            let guard = Job::new();
            assert_ne!(unsafe { AssignProcessToJobObject(guard.0.as_raw_handle(), GetCurrentProcess()) }, 0);
            std::mem::forget(guard);
            match x {
                "port" => a::port(g(1).parse().unwrap(), g(2), a.get(3).map_or(0, |b| b.parse().unwrap()), a.get(4).is_some_and(|h| h == "highest")),
                "hold" => a::hold(g(1).parse().unwrap(), g(2).parse().unwrap()),
                "suspended" => a::suspended(g(1).parse().unwrap()),
                "seal" => a::seal(),
                "teardown" => a::teardown(g(1).parse().unwrap()),
                "restrict" => a::restrict(g(1).parse().unwrap()), "nested" => a::nested(g(1).parse().unwrap()),
                "token" => a::token(),
                "ntqsi" => a::ntqsi(),
                _ => panic!("{x}"),
            }
        }
    }
}
