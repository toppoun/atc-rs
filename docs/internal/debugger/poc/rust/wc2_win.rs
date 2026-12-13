//! DBG1-WC-2 (Windows): what job objects, process creation in a job, and named pipes do. Investigation
//! material only; not product code, and not part of any build or test.
//!
//! Copy this file to `src/main.rs` of an empty package outside the repository, with
//!
//!   [dependencies]
//!   windows-sys = { version = "0.61.2", features = ["Win32_Foundation", "Win32_Security",
//!     "Win32_Storage_FileSystem", "Win32_System_Diagnostics_ToolHelp", "Win32_System_JobObjects",
//!     "Win32_System_IO", "Win32_System_Pipes", "Win32_System_Threading"] }
//!
//! and run `cargo run --release -- <scenario>` from PowerShell. The program puts itself into a job first,
//! so nothing is left when it is stopped, and it ends only processes that it started.
//!
//!   rights                the access that a handle to the job needs for PROC_THREAD_ATTRIBUTE_JOB_LIST
//!   outer                 a host in another job, with and without SILENT_BREAKAWAY_OK
//!   killhost              the host is killed while it starts processes: job list against assigning later
//!   fail                  failed starts, and what they leave
//!   ending                what the job says and what the processes do after TerminateJobObject
//!   total                 the counts of a job with a nested one
//!   limit, nested-seal    ActiveProcessLimit = 0 as a lock against new members
//!   pass <true|false> <chain|tree>   whether one TerminateJobObject misses processes; true: locked before
//!   listed                whether processes that are ending are in a snapshot
//!   order                 whether a snapshot lists older processes first
//!   gap                   section 3.2 of the specification as it was written before WC-2
//!   confirm <spec|strict> <pause us>   the same under stress
//!   open                  how many processes of this system can be opened
//!   last <idle|load>      owner, host, and both killed
//!   hunt <busy threads> <rounds>       both killed: processes left after all recorded ones had ended
//!   escape <busy threads> <rounds> <tree|tree2|tree3>   both killed: processes that get away
//!   record                what a periodic record of the members misses
//!   pipes, first          named pipes
#![allow(clippy::all)]
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, BufRead, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;

pub fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
pub fn err() -> i32 { io::Error::last_os_error().raw_os_error().unwrap() }
pub fn ms(d: Duration) -> f64 { (d.as_secs_f64() * 1e5).round() / 100.0 }
fn unix() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 }
static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub fn fresh() -> String { format!("atc-wc2-probe-{}-{}-{}", std::process::id(), unix(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)) }

pub struct Job(pub OwnedHandle);
impl Job {
    pub fn create(name: Option<&str>, flags: u32) -> Job {
        let n = name.map(|n| w(&format!("Local\\{n}")));
        unsafe {
            let h = CreateJobObjectW(null(), n.as_ref().map_or(null(), |n| n.as_ptr()));
            assert!(!h.is_null());
            let j = Job(OwnedHandle::from_raw_handle(h));
            assert_ne!(j.limits(flags, 0), 0, "{}", err());
            j
        }
    }
    pub fn limits(&self, flags: u32, active: u32) -> i32 {
        let mut l = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        l.BasicLimitInformation.LimitFlags = flags;
        l.BasicLimitInformation.ActiveProcessLimit = active;
        unsafe { SetInformationJobObject(self.0.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const l).cast(), size_of_val(&l) as u32) }
    }
    pub fn open(name: &str, access: u32) -> Result<Job, i32> {
        let h = unsafe { OpenJobObjectW(access, 0, w(&format!("Local\\{name}")).as_ptr()) };
        if h.is_null() { Err(err()) } else { Ok(Job(unsafe { OwnedHandle::from_raw_handle(h) })) }
    }
    pub fn has(&self, p: HANDLE) -> Result<bool, i32> {
        let mut r = 0;
        if unsafe { IsProcessInJob(p, self.0.as_raw_handle(), &mut r) } == 0 { Err(err()) } else { Ok(r != 0) }
    }
    pub fn acc(&self) -> (u32, u32, u32) {
        let mut a = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        assert_ne!(unsafe { QueryInformationJobObject(self.0.as_raw_handle(), JobObjectBasicAccountingInformation, (&raw mut a).cast(), size_of_val(&a) as u32, null_mut()) }, 0);
        (a.TotalProcesses, a.ActiveProcesses, a.TotalTerminatedProcesses)
    }
    pub fn pids(&self) -> Vec<u32> {
        let mut b = vec![0usize; 4100];
        let r = unsafe { QueryInformationJobObject(self.0.as_raw_handle(), JobObjectBasicProcessIdList, b.as_mut_ptr().cast(), (b.len() * 8) as u32, null_mut()) };
        assert_ne!(r, 0, "{}", err());
        let n = (b[0] >> 32) as usize;
        b[1..1 + n].iter().map(|&p| p as u32).collect()
    }
    pub fn kill(&self) { assert_ne!(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) }, 0); }
}
pub fn open(pid: u32, access: u32) -> Result<OwnedHandle, i32> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    if h.is_null() { Err(err()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(h) }) }
}
pub const QS: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
pub fn ended(h: &OwnedHandle) -> bool { unsafe { WaitForSingleObject(h.as_raw_handle(), 0) == WAIT_OBJECT_0 } }
pub fn wait(h: &OwnedHandle, ms: u32) -> bool { unsafe { WaitForSingleObject(h.as_raw_handle(), ms) == WAIT_OBJECT_0 } }
pub fn snapshot() -> Vec<(u32, u32, String)> {
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert!(s != INVALID_HANDLE_VALUE);
        let s = OwnedHandle::from_raw_handle(s);
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut v = vec![];
        let mut more = Process32FirstW(s.as_raw_handle(), &mut e);
        while more != 0 {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            v.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
            more = Process32NextW(s.as_raw_handle(), &mut e);
        }
        v
    }
}
pub struct Made { pub p: OwnedHandle, pub t: OwnedHandle, pub pid: u32 }
impl Made { pub fn resume(&self) { assert_eq!(unsafe { ResumeThread(self.t.as_raw_handle()) }, 1); } }
/// Suspended if `suspended`, in `jobs` from its creation.
pub fn spawn(exe: &str, line: &str, jobs: &[HANDLE], suspended: bool) -> Result<Made, i32> {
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
pub fn me() -> String { std::env::current_exe().unwrap().to_str().unwrap().into() }
pub fn handles() -> u32 { let mut n = 0; unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut n) }; n }
pub fn spread(mut v: Vec<f64>) -> String { if v.is_empty() { return "-".into() } v.sort_by(f64::total_cmp); format!("min {} / median {} / max {} (n={})", v[0], v[v.len() / 2], v[v.len() - 1], v.len()) }
pub const KILL: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

/// A process of this program with pipes, in no additional job.
pub struct Role { pub c: std::process::Child, pub out: io::BufReader<std::process::ChildStdout> }
impl Role {
    pub fn start(args: &[&str]) -> Role {
        let mut c = Command::new(me()).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let out = io::BufReader::new(c.stdout.take().unwrap());
        Role { c, out }
    }
    pub fn line(&mut self) -> String { let mut s = String::new(); self.out.read_line(&mut s).unwrap(); s.trim().into() }
    pub fn tell(&mut self, s: &str) { writeln!(self.c.stdin.as_mut().unwrap(), "{s}").unwrap(); }
}
impl Drop for Role { fn drop(&mut self) { let _ = self.c.kill(); let _ = self.c.wait(); } }

mod a {
use crate::*;

pub fn rights() {
    let name = fresh();
    let job = Job::create(Some(&name), KILL);
    for (what, access) in [("ASSIGN", 1), ("SET_ATTRIBUTES", 2), ("QUERY", 4), ("TERMINATE", 8), ("ASSIGN|QUERY", 5), ("ASSIGN|QUERY|TERMINATE", 13)] {
        let opened = Job::open(&name, access).unwrap();
        match spawn(&me(), "sleep", &[opened.0.as_raw_handle()], true) {
            Ok(m) => println!("open {what}: created; member={:?} active={:?} (suspended)", job.has(m.p.as_raw_handle()), job.acc()),
            Err(e) => println!("open {what}: CreateProcess error {e}"),
        }
        job.kill();
    }
    let m = spawn(&me(), "sleep", &[job.0.as_raw_handle()], false).unwrap();
    println!("not suspended: member right after CreateProcess={:?}", job.has(m.p.as_raw_handle()));
    println!("second creation of the name: error {}", unsafe { let h = CreateJobObjectW(null(), w(&format!("Local\\{name}")).as_ptr()); let e = err(); CloseHandle(h); e });
    let mut flags = 9; unsafe { GetHandleInformation(job.0.as_raw_handle(), &mut flags) }; println!("handle flags {flags}");
}

/// In an outer job: starts a child with a job list and reports.
pub fn outer_host(name: &str) {
    let mut s = String::new(); io::stdin().read_line(&mut s).unwrap();
    let job = Job::open(name, 13).unwrap();
    match spawn(&me(), "sleep", &[job.0.as_raw_handle()], true) { Ok(m) => { m.resume(); println!("{}", m.pid) } Err(e) => println!("error {e}") }
    match spawn(&me(), "sleep", &[job.0.as_raw_handle()], true) { Ok(m) => { m.resume(); println!("{}", m.pid) } Err(e) => println!("error {e}") }
    let _ = io::stdin().read_line(&mut s);
    std::thread::sleep(Duration::from_secs(40));
}
pub fn outer() {
    const SILENT: u32 = JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK; const BREAK: u32 = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    for (what, flags) in [("KILL|SILENT_BREAKAWAY", KILL | SILENT), ("KILL", KILL), ("KILL|BREAKAWAY_OK", KILL | BREAK), ("no limits", 0)] {
        let name = fresh();
        let job = Job::create(Some(&name), KILL);
        let outer = Job::create(None, flags);
        let mut host = Role::start(&["outer-host", &name]);
        assert_ne!(unsafe { AssignProcessToJobObject(outer.0.as_raw_handle(), host.c.as_raw_handle()) }, 0);
        host.tell("go");
        let first = host.line(); let second = host.line();
        let Ok(pid) = first.parse::<u32>() else { println!("{what}: {first}"); continue };
        let p = open(pid, QS).unwrap();
        println!("{what}: child in the job={:?}, in the outer one={:?}; host in the job={:?}; second child: {}", job.has(p.as_raw_handle()), outer.has(p.as_raw_handle()), job.has(host.c.as_raw_handle()), if second.starts_with("error") { second } else { "ok".into() });
        let hp = open(host.c.id(), QS).unwrap();
        drop(outer);
        let host_ended = wait(&hp, 300);
        println!("   outer job closed: host ended={host_ended}, child ended within 0.5 s={}", wait(&p, 500));
        job.kill(); println!("   TerminateJobObject: child ended={}", wait(&p, 3000));
    }
}

/// Keeps starting suspended processes until it is killed. "list": in the job from the start; "assign": put there afterwards.
pub fn spawner(name: &str, mode: &str) {
    let job = Job::open(name, 13).unwrap();
    println!("ready");
    let exe = me();
    loop {
        let list = [job.0.as_raw_handle()];
        let m = spawn(&exe, "sleep", if mode == "list" { &list } else { &[] }, true).unwrap();
        if mode != "list" { assert_ne!(unsafe { AssignProcessToJobObject(list[0], m.p.as_raw_handle()) }, 0); }
        unsafe { TerminateProcess(m.p.as_raw_handle(), 0) };
    }
}
/// Kills the spawner at any moment. Its children are told by their parent's number, which is held.
pub fn killhost() {
    for mode in ["assign", "list"] {
        let (mut outside, mut inside, rounds) = (0, 0, 400);
        for i in 0..rounds {
            let name = fresh();
            let job = Job::create(Some(&name), KILL);
            let mut s = Role::start(&["spawner", &name, mode]);
            let host = open(s.c.id(), QS).unwrap();
            assert_eq!(s.line(), "ready");
            let t = Instant::now(); let until = Duration::from_micros(500 + (i as u64 * 37) % 9000); while t.elapsed() < until {}
            s.c.kill().unwrap(); wait(&host, 5000);
            for (pid, parent, _) in snapshot() {
                if parent != s.c.id() { continue }
                let Ok(p) = open(pid, QS | PROCESS_TERMINATE) else { continue };
                if ended(&p) { continue }
                if job.has(p.as_raw_handle()).unwrap() { inside += 1 } else { outside += 1; unsafe { TerminateProcess(p.as_raw_handle(), 9) }; }
            }
            job.kill();
        }
        println!("{mode}: host killed {rounds} times; children left in the job {inside}, OUTSIDE the job {outside}");
    }
}

pub fn fail() {
    let job = Job::create(None, KILL);
    let list = [job.0.as_raw_handle()];
    let exe = me();
    let before = handles();
    let mut errors = BTreeMap::new();
    for _ in 0..500 {
        for (what, r) in [("missing program", spawn("C:\\no\\such.exe", "", &list, true)), ("not a program", spawn("C:\\Windows\\win.ini", "", &list, true)), ("event instead of a job", { let e = unsafe { OwnedHandle::from_raw_handle(CreateEventW(null(), 1, 0, null())) }; spawn(&exe, "sleep", &[e.as_raw_handle()], true) })] {
            *errors.entry((what, r.err())).or_insert(0) += 1;
        }
    }
    println!("{errors:?}\nhandles {before} -> {}; job {:?}", handles(), job.acc());
    job.kill();
    let m = spawn(&exe, "sleep", &list, false).unwrap();
    println!("created in a job after TerminateJobObject: runs={} {:?}", !wait(&m.p, 300), job.acc());
    job.kill(); wait(&m.p, 3000);
    // Two jobs that are not nested.
    let other = Job::create(None, KILL);
    println!("two jobs in one list: {:?}", spawn(&exe, "sleep", &[job.0.as_raw_handle(), other.0.as_raw_handle()], true).map(|m| (job.has(m.p.as_raw_handle()), other.has(m.p.as_raw_handle()))));
}

pub fn ending() {
    let exe = me();
    let (mut zero, mut alive, mut lists, mut member_alive, mut listed) = (0, 0, 0, 0, 0);
    let mut times = vec![];
    for _ in 0..100 {
        let job = Job::create(None, KILL);
        let made: Vec<_> = (0..10).map(|_| spawn(&exe, "sleep", &[job.0.as_raw_handle()], false).unwrap()).collect();
        std::thread::sleep(Duration::from_millis(20));
        let t = Instant::now();
        job.kill();
        zero += (job.acc().1 == 0) as u32; lists += job.pids().len();
        alive += made.iter().filter(|m| !ended(&m.p)).count();
        for m in &made { let member = job.has(m.p.as_raw_handle()).unwrap(); if !ended(&m.p) && member { member_alive += 1 } }
        let s: HashSet<u32> = snapshot().into_iter().map(|x| x.0).collect();
        listed += made.iter().filter(|m| !ended(&m.p) && s.contains(&m.pid)).count();
        for m in &made { wait(&m.p, 5000); }
        times.push(ms(t.elapsed()));
    }
    println!("after TerminateJobObject, 100 x 10 processes: active=0 in {zero} rounds; numbers listed {lists}; still running {alive}; of those a member {member_alive}; in a snapshot {listed}; ms until all ended: {}", spread(times));
    // What is left of an ended process while it is held.
    let job = Job::create(None, KILL);
    let m = spawn(&exe, "exit 0", &[job.0.as_raw_handle()], false).unwrap();
    wait(&m.p, 5000); std::thread::sleep(Duration::from_millis(50));
    println!("ended and held: member={:?}, opened by its number={}, in a snapshot={}, in the list={}", job.has(m.p.as_raw_handle()), open(m.pid, QS).is_ok(), snapshot().iter().any(|x| x.0 == m.pid), job.pids().contains(&m.pid));
    let s = spawn(&exe, "sleep", &[job.0.as_raw_handle()], true).unwrap();
    job.kill(); println!("a suspended process ends: {}", wait(&s.p, 3000));
}

pub fn nest() {
    let inner = Job::create(None, KILL);
    let m = spawn(&me(), "sleep", &[inner.0.as_raw_handle()], false).unwrap();
    println!("{}", m.pid); std::thread::sleep(Duration::from_secs(40));
}
pub fn total() {
    let exe = me();
    let job = Job::create(None, KILL);
    println!("new {:?} (total, active, terminated)", job.acc());
    let m = spawn(&exe, "exit 0", &[job.0.as_raw_handle()], false).unwrap(); wait(&m.p, 5000);
    println!("one that ended {:?}", job.acc());
    let m = spawn(&exe, "nest", &[job.0.as_raw_handle()], false).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    println!("one that made a nested job with a child {:?}, list {}", job.acc(), job.pids().len());
    let all: Vec<_> = job.pids().iter().map(|&p| open(p, QS).unwrap()).collect();
    println!("IsProcessInJob of all: {:?}", all.iter().map(|p| job.has(p.as_raw_handle()).unwrap()).collect::<Vec<_>>());
    job.kill(); println!("all ended: {}", all.iter().all(|p| wait(p, 3000))); drop(m);
}

pub fn limit() {
    let exe = me();
    for active in [0u32, 1] {
        let job = Job::create(None, KILL);
        let first = spawn(&exe, &format!("tree {} 4 \"{exe}\"", unix() + 8000), &[job.0.as_raw_handle()], false).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let set = job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, active);
        println!("ActiveProcessLimit={active}: set={} {}", set, if set == 0 { err().to_string() } else { "".into() });
        if set == 0 { job.kill(); continue }
        std::thread::sleep(Duration::from_millis(50)); let a = job.acc(); std::thread::sleep(Duration::from_millis(200)); let b = job.acc();
        println!("  members start more: {a:?} -> {b:?}; first still runs={}", !ended(&first.p));
        println!("  creation from outside: {:?}", spawn(&exe, "sleep", &[job.0.as_raw_handle()], true).map(|m| { std::thread::sleep(Duration::from_millis(50)); (job.has(m.p.as_raw_handle()), ended(&m.p)) }));
        job.kill(); wait(&first.p, 3000);
        let r = spawn(&exe, "sleep", &[job.0.as_raw_handle()], true).map(|m| { std::thread::sleep(Duration::from_millis(50)); (job.has(m.p.as_raw_handle()), ended(&m.p)) });
        println!("  creation after TerminateJobObject: {r:?} {:?}", job.acc());
        let m = spawn(&exe, "sleep", &[], true).unwrap();
        let r = unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), m.p.as_raw_handle()) }; let e = err();
        println!("  AssignProcessToJobObject: {r} error {e}; the process ended={}", wait(&m.p, 300));
        unsafe { TerminateProcess(m.p.as_raw_handle(), 0) };
        job.kill();
    }
}

pub fn openable() {
    let mut c = BTreeMap::new();
    let all = snapshot();
    for (pid, _, _) in &all {
        if *pid == 0 { continue }
        let full = open(*pid, QS).map(|_| ());
        let q = open(*pid, PROCESS_QUERY_LIMITED_INFORMATION).map(|_| ());
        *c.entry(format!("QUERY|SYNC {full:?}, QUERY only {q:?}")).or_insert(0) += 1;
    }
    println!("{} processes", all.len()); for (k, v) in c { println!("  {v}: {k}"); }
    let t = Instant::now(); for _ in 0..50 { snapshot(); } println!("snapshot {} ms", ms(t.elapsed()) / 50.0);
    let job = Job::create(None, KILL);
    let t = Instant::now(); for _ in 0..50 { for (p, _, _) in &all { if let Ok(h) = open(*p, QS) { let _ = job.has(h.as_raw_handle()); } } } println!("opening and asking all {} ms", ms(t.elapsed()) / 50.0);
}

/// `how`: "spec" is 3.2 as written; "strict" wants a look in which no listed process is a member that was not
/// known to have ended before, or has vanished. A pause between the list and the questions widens the window.
pub fn confirm_race(how: &str, pause_us: u64) {
    let exe = me();
    let (mut wrong, mut rounds_taken, mut took, mut gave_up) = (0, vec![], vec![], 0);
    let rounds = 150;
    for _ in 0..rounds {
        let job = Job::create(None, KILL);
        let end = unix() + 6000;
        for _ in 0..4 { spawn(&exe, &format!("chain {end} \"{exe}\""), &[job.0.as_raw_handle()], false).unwrap(); }
        std::thread::sleep(Duration::from_millis(30));
        let t = Instant::now();
        let mut held: HashMap<u32, OwnedHandle> = HashMap::new();
        let mut n = 0;
        let confirmed = loop {
            n += 1;
            if t.elapsed() > Duration::from_secs(5) { break false }
            job.kill();
            let list = snapshot();
            let p0 = Instant::now(); while p0.elapsed() < Duration::from_micros(pause_us) {}
            let mut left = false; let mut waitfor = vec![];
            for (pid, _, _) in list {
                if pid == 0 || held.contains_key(&pid) { continue }
                match open(pid, QS) {
                    Ok(h) => if job.has(h.as_raw_handle()).unwrap() {
                        if how == "strict" || !ended(&h) { left = true; waitfor.push((pid, h)); }
                    },
                    Err(87) => if how == "strict" { left = true },
                    Err(_) => {}
                }
            }
            if !left { break true }
            for (pid, h) in waitfor { wait(&h, 5000); if how == "strict" { held.insert(pid, h); } }
        };
        took.push(ms(t.elapsed())); rounds_taken.push(n as f64);
        if !confirmed { gave_up += 1 }
        // The chain goes on for seconds if one link was missed.
        let before = job.acc().0; std::thread::sleep(Duration::from_millis(60));
        if confirmed && (job.acc().0 != before || job.acc().1 != 0) { wrong += 1 }
        job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 1); for _ in 0..50 { job.kill(); if job.acc().1 == 0 { break } }
    }
    println!("{how}, pause {pause_us} us: {rounds} rounds, confirmed although a member went on: {wrong}; gave up {gave_up}; looks {}; ms {}", spread(rounds_taken), spread(took));
}

/// How often one TerminateJobObject misses a process that a member was creating.
pub fn pass(seal: bool, kind: &str) {
    let exe = me();
    let (mut missed, mut none_alive, mut attempts) = (0, 0, vec![]);
    let rounds = 400;
    for i in 0..rounds {
        let job = Job::create(None, KILL);
        let end = unix() + 4000;
        let n = 4;
        for _ in 0..n { spawn(&exe, &if kind == "chain" { format!("chain {end} \"{exe}\"") } else { format!("tree {end} 6 \"{exe}\"") }, &[job.0.as_raw_handle()], false).unwrap(); }
        let t = Instant::now(); let until = Duration::from_micros(30000 + (i as u64 * 91) % 9000); while t.elapsed() < until {}
        if job.acc().1 == 0 { none_alive += 1 }
        if seal { assert_eq!(job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0), 1); }
        let before = job.acc().0;
        job.kill();
        std::thread::sleep(Duration::from_millis(40));
        let a = job.acc();
        if a.1 != 0 || a.0 != before { missed += 1; attempts.push((a.0 - before) as f64) }
        job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0); job.kill();
    }
    println!("{kind}, sealed first={seal}: {rounds} rounds (nobody alive at the start: {none_alive}); processes joined during or after one TerminateJobObject in {missed}; how many: {}", spread(attempts));
}
pub fn nested_seal() {
    let exe = me();
    let job = Job::create(None, KILL);
    let inner = Job::create(None, KILL);
    // A member that is also in a nested job without a limit keeps starting children.
    let m = spawn(&exe, &format!("tree {} 4 \"{exe}\"", unix() + 8000), &[job.0.as_raw_handle(), inner.0.as_raw_handle()], false).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    println!("before: outer {:?} inner {:?}", job.acc(), inner.acc());
    job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0);
    std::thread::sleep(Duration::from_millis(50)); let a = (job.acc(), inner.acc()); std::thread::sleep(Duration::from_millis(200));
    println!("sealed: {a:?} -> {:?}; still runs {}", (job.acc(), inner.acc()), !ended(&m.p));
    println!("assigning to the inner one: {:?}", spawn(&exe, "sleep", &[inner.0.as_raw_handle()], true).map(|m| (job.has(m.p.as_raw_handle()), inner.has(m.p.as_raw_handle()))));
    job.kill(); println!("ended {}", wait(&m.p, 3000));
}
/// Are processes that are ending in a snapshot? Asked with many, so that some outlive the snapshot.
pub fn listed() {
    let exe = me();
    let (mut alive_listed, mut alive_not, mut ended_listed, mut vanished) = (0, 0, 0, 0);
    for _ in 0..30 {
        let job = Job::create(None, KILL);
        let made: Vec<_> = (0..120).map(|_| spawn(&exe, "sleep", &[job.0.as_raw_handle()], true).unwrap()).collect();
        for m in &made { m.resume() }
        std::thread::sleep(Duration::from_millis(100));
        job.kill();
        let s: HashSet<u32> = snapshot().into_iter().map(|x| x.0).collect();
        for m in &made { match (ended(&m.p), s.contains(&m.pid)) { (false, true) => alive_listed += 1, (false, false) => alive_not += 1, (true, true) => ended_listed += 1, _ => {} } }
        let gone: Vec<u32> = s.iter().copied().filter(|p| *p != 0 && open(*p, QS).is_err_and(|e| e == 87)).collect();
        vanished += gone.len();
        for m in &made { wait(&m.p, 5000); }
    }
    println!("right after the snapshot: alive and listed {alive_listed}, alive and NOT listed {alive_not}, ended but listed {ended_listed}; others that had vanished when asked {vanished}");
}
/// The order of a snapshot against the creation times of the processes in it, while others come and go.
pub fn order() {
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let exe = me(); let job = Job::create(None, KILL);
    spawn(&exe, &format!("tree {} 4 \"{exe}\"", unix() + 4000), &[job.0.as_raw_handle()], false).unwrap();
    let (mut compared, mut younger_first) = (0, 0); let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        let mut last = 0u64;
        for (pid, _, _) in snapshot() {
            if pid == 0 { continue }
            let Ok(h) = open(pid, QS) else { continue };
            let [mut c, mut e, mut k, mut u] = [FILETIME::default(); 4];
            unsafe { GetProcessTimes(h.as_raw_handle(), &mut c, &mut e, &mut k, &mut u) };
            let created = (c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64;
            compared += 1; if created < last { younger_first += 1 } last = last.max(created);
        }
    }
    println!("{compared} processes in snapshots compared; listed after a younger one: {younger_first}");
}
/// 3.2 as written, when the creator ends between the list and the questions.
pub fn gap() {
    let exe = me();
    let job = Job::create(None, KILL);
    let mut r = Role::start(&["late", &exe]);
    assert_ne!(unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), r.c.as_raw_handle()) }, 0);
    let p = open(r.c.id(), QS).unwrap();
    let list = snapshot();
    r.tell("go"); let child: u32 = r.line().parse().unwrap(); wait(&p, 5000);
    let living = list.iter().filter(|x| x.0 != 0 && open(x.0, QS).is_ok_and(|h| job.has(h.as_raw_handle()).unwrap() && !ended(&h))).count();
    let c = open(child, QS).unwrap();
    println!("members found living by the look: {living}; the child is a member={:?} and runs={}", job.has(c.as_raw_handle()), !ended(&c));
}
pub fn late(exe: &str) {
    let mut s = String::new(); io::stdin().read_line(&mut s).unwrap();
    let c = Command::new(exe).arg("sleep").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    println!("{}", c.id());
}
}
mod b {
use crate::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::*;
use windows_sys::Win32::System::Pipes::*;

/// Holds the job (creates it if `kind` is "owner", with members) until it is killed.
pub fn holder(kind: &str, name: &str, count: u32, exe: &str) {
    let job = if kind == "owner" { Job::create(Some(name), KILL) } else { Job::open(name, 13).unwrap() };
    if kind == "owner" {
        for i in 0..count {
            let line = if exe.contains("tree") { format!("tree {} 4 \"{exe}\"", super::unix() + 20000) } else { "sleep".into() };
            let _ = i; let m = spawn(exe, &line, &[job.0.as_raw_handle()], false).unwrap(); println!("{}", m.pid);
        }
    }
    println!("held"); std::thread::sleep(Duration::from_secs(40));
}
fn copies(exe: &str) -> Vec<u32> { let n = std::path::Path::new(exe).file_name().unwrap().to_str().unwrap().to_owned(); snapshot().into_iter().filter(|x| x.2 == n).map(|x| x.0).collect() }
fn round(kind: &str, count: u32, victims: &str) -> (Option<f64>, Option<f64>, usize, bool) {
    let exe = std::env::temp_dir().join(format!("{}-{kind}.exe", fresh())); std::fs::copy(me(), &exe).unwrap(); let exe = exe.to_str().unwrap().to_owned();
    let name = fresh();
    let mut owner = Role::start(&["holder", "owner", &name, &count.to_string(), &exe]);
    let members: Vec<_> = (0..count).map(|_| open(owner.line().parse().unwrap(), QS).unwrap()).collect();
    assert_eq!(owner.line(), "held");
    let mut host = Role::start(&["holder", "host", &name, "0", "-"]); assert_eq!(host.line(), "held");
    std::thread::sleep(Duration::from_millis(60));
    let t = Instant::now();
    if victims != "host" { owner.c.kill().unwrap(); } if victims != "owner" { host.c.kill().unwrap(); }
    let (mut name_gone, mut all, mut alive_at_name) = (None, None, false);
    while t.elapsed() < Duration::from_millis(if victims == "both" { 5000 } else { 1000 }) && (name_gone.is_none() || all.is_none()) {
        if name_gone.is_none() && matches!(Job::open(&name, 4), Err(2)) { name_gone = Some(ms(t.elapsed())); alive_at_name = members.iter().any(|m| !ended(m)); }
        if all.is_none() && members.iter().all(ended) { all = Some(ms(t.elapsed())); }
    }
    std::thread::sleep(Duration::from_millis(100));
    // After the loss of one holder all of them, as it should be.
    let left = copies(&exe);
    for &p in &left { match open(p, QS | PROCESS_TERMINATE) { Err(e) => println!("   left {p}: cannot be opened, {e}"), Ok(h) => { let mut inside = 0; unsafe { IsProcessInJob(h.as_raw_handle(), null_mut(), &mut inside) }; let e = ended(&h); let t = Instant::now(); let w = wait(&h, 3000); println!("   left {p}: held before={}, in any job={inside}, had ended={e}, ended within 3 s={w} after {} ms", members.iter().any(|m| unsafe { GetProcessId(m.as_raw_handle()) } == p), ms(t.elapsed())); unsafe { TerminateProcess(h.as_raw_handle(), 0) }; } } }
    let left = left.len();
    drop((owner, host)); for m in &members { wait(m, 5000); }
    for _ in 0..200 { if std::fs::remove_file(&exe).is_ok() { break } std::thread::sleep(Duration::from_millis(5)); }
    (name_gone, all, left, alive_at_name)
}
pub fn last(load: bool) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if load { for _ in 0..64 { let s = stop.clone(); std::thread::spawn(move || while !s.load(std::sync::atomic::Ordering::Relaxed) { std::hint::black_box(0); }); } }
    for victims in ["owner", "host"] { let r = round("sleep", 3, victims); println!("{victims} killed alone: name gone {:?}, all ended {:?}, left after 1 s: {}", r.0, r.1, r.2); }
    for (kind, count, n) in [("sleep", 3, 30), ("sleep", 40, 15), ("tree", 4, 80)] {
        let (mut a, mut b, mut left, mut alive) = (vec![], vec![], 0, 0);
        for _ in 0..n { let r = round(kind, count, "both"); a.push(r.0.unwrap_or(-1.0)); b.push(r.1.unwrap_or(-1.0)); left += r.2; alive += r.3 as u32; }
        println!("both killed, load={load}, {count} x {kind}: name gone ms {}; those that were held ended ms {}; a member ran when the name was gone {alive}/{n}; processes of that program 100 ms later: {left}", spread(a), spread(b));
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
}
/// What a look at the list of members every `every` ms misses.
pub fn record() {
    for every in [50u64, 10] { for kind in ["chain", "tree"] {
        let exe = me(); let job = Job::create(None, KILL); let end = super::unix() + 1500;
        for _ in 0..2 { spawn(&exe, &if kind == "chain" { format!("chain {end} \"{exe}\"") } else { format!("tree {end} 2 \"{exe}\"") }, &[job.0.as_raw_handle()], false).unwrap(); }
        let mut seen = HashSet::new(); let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1000) { seen.extend(job.pids()); std::thread::sleep(Duration::from_millis(every)); }
        let total = job.acc().0; let now = job.pids(); let unseen = now.iter().filter(|p| !seen.contains(p)).count();
        println!("every {every} ms, {kind}: {total} processes were members, {} recorded; of {} running at the end {unseen} were not recorded", seen.len(), now.len()); job.limits(KILL | JOB_OBJECT_LIMIT_ACTIVE_PROCESS, 0); job.kill();
    } }
}

struct Pipe(OwnedHandle);
fn pipe(name: &str, first: bool) -> Result<Pipe, i32> {
    let h = unsafe { CreateNamedPipeW(w(name).as_ptr(), PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 }, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, 1, 65536, 65536, 0, null()) };
    if h == INVALID_HANDLE_VALUE { Err(err()) } else { Ok(Pipe(unsafe { OwnedHandle::from_raw_handle(h) })) }
}
fn connect(name: &str) -> Result<std::fs::File, i32> { std::fs::OpenOptions::new().write(true).open(name).map_err(|e| e.raw_os_error().unwrap()) }
impl Pipe {
    fn event() -> OwnedHandle { unsafe { OwnedHandle::from_raw_handle(CreateEventW(null(), 1, 0, null())) } }
    fn finish(&self, o: &mut OVERLAPPED, ok: i32) -> Result<u32, i32> {
        if ok == 0 && err() != ERROR_IO_PENDING as i32 { return Err(err()) }
        let mut n = 0;
        if unsafe { WaitForSingleObject(o.hEvent, 300) } != WAIT_OBJECT_0 { unsafe { CancelIoEx(self.0.as_raw_handle(), o) }; let r = unsafe { GetOverlappedResult(self.0.as_raw_handle(), o, &mut n, 1) }; return if r == 0 { Err(-err()) } else { Ok(n) } }
        if unsafe { GetOverlappedResult(self.0.as_raw_handle(), o, &mut n, 0) } == 0 { Err(err()) } else { Ok(n) }
    }
    fn accept(&self) -> Result<u32, i32> { let e = Self::event(); let mut o = OVERLAPPED { hEvent: e.as_raw_handle(), ..Default::default() }; let ok = unsafe { ConnectNamedPipe(self.0.as_raw_handle(), &mut o) }; self.finish(&mut o, ok) }
    fn read(&self) -> Result<u32, i32> { let e = Self::event(); let mut o = OVERLAPPED { hEvent: e.as_raw_handle(), ..Default::default() }; let mut b = [0u8; 4096]; let ok = unsafe { ReadFile(self.0.as_raw_handle(), b.as_mut_ptr(), 4096, null_mut(), &mut o) }; self.finish(&mut o, ok) }
    fn peek(&self) -> Result<u32, i32> { let mut n = 0; if unsafe { PeekNamedPipe(self.0.as_raw_handle(), null_mut(), 0, null_mut(), &mut n, null_mut()) } == 0 { Err(err()) } else { Ok(n) } }
    fn client(&self) -> Result<u32, i32> { let mut n = 0; if unsafe { GetNamedPipeClientProcessId(self.0.as_raw_handle(), &mut n) } == 0 { Err(err()) } else { Ok(n) } }
}
pub fn client(name: &str, how: &str) {
    let mut f = std::fs::OpenOptions::new().write(true).open(name).unwrap(); if how == "write" { f.write_all(b"x").unwrap(); }
    println!("open"); let mut s = String::new(); let _ = io::stdin().read_line(&mut s);
}
/// Positive: a result. Negative: the error after a cancellation at 300 ms (-995 = cancelled, nothing had happened).
pub fn pipes() {
    let n = format!("\\\\.\\pipe\\{}", fresh());
    let p = pipe(&n, true).unwrap();
    println!("second instance, first-instance flag: {:?}; without: {:?}", pipe(&n, true).err(), pipe(&n, false).err());
    println!("not connected: peek {:?}, read {:?}, client {:?}, accept {:?}", p.peek(), p.read(), p.client(), p.accept());
    let mut c = connect(&n).unwrap();
    println!("connected before accept: accept {:?}, peek {:?}, client is this process {:?}", p.accept(), p.peek(), p.client().map(|x| x == std::process::id()));
    println!("another client: {:?}", connect(&n).err());
    println!("nothing written: read {:?}", p.read());
    c.write_all(b"").unwrap(); println!("zero bytes written: read {:?}", p.read());
    let ok = unsafe { WriteFile(c.as_raw_handle(), b"".as_ptr(), 0, &mut 0, null_mut()) }; println!("WriteFile of 0 bytes {ok}: peek {:?} read {:?}", p.peek(), p.read());
    c.write_all(b"abc").unwrap(); drop(c);
    println!("closed with 3 bytes left: peek {:?} client {:?} read {:?} read {:?} peek {:?}", p.peek(), p.client().is_ok(), p.read(), p.read(), p.peek());
    println!("connecting again: {:?}; accept {:?}", connect(&n).err(), p.accept());
    drop(p);
    println!("after the server closed: client {:?}, new server {:?}", connect(&n).err(), pipe(&n, true).err());
    // connect, write and close before anybody accepts
    let p = pipe(&n, true).unwrap(); connect(&n).unwrap().write_all(b"ab").unwrap();
    println!("connected and closed before accept: accept {:?} read {:?} read {:?}", p.accept(), p.read(), p.read()); drop(p);
    let p = pipe(&n, true).unwrap(); drop(connect(&n).unwrap());
    println!("the same without data: accept {:?} read {:?}", p.accept(), p.read()); drop(p);
    // the server closes while a client still holds its end
    let p = pipe(&n, true).unwrap(); let mut c = connect(&n).unwrap(); p.accept().unwrap_err(); c.write_all(b"old").unwrap(); drop(p);
    let again = pipe(&n, true); println!("a client still has its end: new server {:?}", again.as_ref().err());
    println!("   the old client writes: {:?}", c.write_all(b"old").map_err(|e| e.raw_os_error()));
    if let Ok(q) = &again { println!("   the new one sees: accept {:?}, peek {:?}; a new client {:?}", q.accept(), q.peek(), connect(&n).err()); }
    drop(again); drop(c);
    // the same with a client in another process
    let p = pipe(&n, true).unwrap(); let mut r = Role::start(&["client", &n, "write"]); assert_eq!(r.line(), "open"); drop(p);
    let again = pipe(&n, true); println!("a client process still has its end: new server {:?}", again.as_ref().err()); drop(again); drop(r);
    // remote
    let p = pipe(&n, true).unwrap(); let remote = n.replace("\\\\.\\", "\\\\localhost\\"); println!("as \\\\localhost: {:?}", connect(&remote).err()); drop(p);
    let h = unsafe { CreateNamedPipeW(w(&n).as_ptr(), PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE, 1, 65536, 65536, 0, null()) }; println!("as \\\\localhost, remote clients not refused: {:?}", connect(&remote).err()); unsafe { CloseHandle(h) };
    // blocked writer when the server goes
    let p = pipe(&n, true).unwrap(); let mut c = connect(&n).unwrap(); let t = std::thread::spawn(move || { let mut k = 0; loop { if let Err(e) = c.write_all(&[0; 65536]) { return (k, e.raw_os_error()) } k += 1; } });
    std::thread::sleep(Duration::from_millis(100)); println!("blocked writer: peek {:?}", p.peek()); drop(p); println!("   after the server closed {:?}", t.join().unwrap());
}
/// Members keep starting children that would run for 40 s. What is left after owner and host are gone?
pub fn escape(load: u32, n: u32, kind: &str) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for _ in 0..load { let s = stop.clone(); std::thread::spawn(move || while !s.load(std::sync::atomic::Ordering::Relaxed) { std::hint::black_box(0); }); }
    let mut late = BTreeMap::new(); let mut longest = 0f64; let mut first_look = 0; let mut after_held = vec![];
    for i in 0..n {
        let exe = std::env::temp_dir().join(format!("{}-esc.exe", fresh())); std::fs::copy(me(), &exe).unwrap(); let exe = exe.to_str().unwrap().to_owned();
        let name = fresh();
        let mut owner = Role::start(&["holder2", &name, &exe, kind]); assert_eq!(owner.line(), "held");
        let watch = Job::open(&name, 4).unwrap();
        let mut held: HashMap<u32, OwnedHandle> = HashMap::new();
        std::thread::sleep(Duration::from_micros(80000 + (i as u64 * 613) % 30000));
        for p in watch.pids() { if let Ok(h) = open(p, QS) { held.insert(p, h); } }
        drop(watch);
        let t = Instant::now(); owner.c.kill().unwrap();
        while !matches!(Job::open(&name, 4), Err(2)) { }
        while !held.values().all(ended) { std::thread::yield_now() }
        let t_held = t.elapsed();
        // everything recorded has ended and the name is gone: is anything else left?
        let left = copies(&exe); first_look += (!left.is_empty()) as u32; let unrec = left.iter().filter(|p| !held.contains_key(p)).count();
        let mut seen: Vec<(u32, OwnedHandle)> = left.iter().filter_map(|&p| open(p, QS).ok().map(|h| (p, h))).collect();
        while t.elapsed() < t_held + Duration::from_millis(1500) { let l = copies(&exe); if l.is_empty() { break } for p in l { if !seen.iter().any(|x| x.0 == p) { if let Ok(h) = open(p, QS) { seen.push((p, h)); } } } }
        let last = t.elapsed(); if unrec > 0 { after_held.push(ms(last - t_held)); longest = longest.max(ms(last)); }
        let survivors = copies(&exe); for p in &survivors { *late.entry("alive 1.5 s later").or_insert(0) += 1; if let Ok(h) = open(*p, PROCESS_TERMINATE | QS) { let mut inside = 0; unsafe { IsProcessInJob(h.as_raw_handle(), null_mut(), &mut inside); TerminateProcess(h.as_raw_handle(), 0); } println!("   survivor {p}: in any job {inside}"); } }
        drop(owner); for _ in 0..400 { if std::fs::remove_file(&exe).is_ok() { break } std::thread::sleep(Duration::from_millis(5)); }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    println!("load {load}, {kind}: {n} rounds; unrecorded processes still listed after the name was gone and all recorded ones had ended: {} rounds (any listed {first_look}); they were listed for another {}; longest after the kill {longest} ms; {late:?}", after_held.len(), spread(after_held.clone()));
}
pub fn holder2(name: &str, exe: &str, kind: &str) {
    let job = Job::create(Some(name), KILL);
    for _ in 0..4 { let m = spawn(exe, &format!("{kind} {} 4 \"{exe}\"", super::unix() + 20000), &[job.0.as_raw_handle()], false).unwrap(); std::mem::forget(m); }
    println!("held"); std::thread::sleep(Duration::from_secs(40));
}
pub fn tree2(end: u64, n: u32, exe: &str) {
    let ts: Vec<_> = (0..n).map(|_| { let e = exe.to_string(); std::thread::spawn(move || while super::unix() < end { if let Ok(mut c) = Command::new(&e).arg("sleep").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() { let _ = c.kill(); let _ = c.wait(); } }) }).collect();
    for t in ts { let _ = t.join(); }
}
/// The flag against a foreign server with more instances.
pub fn first() {
    let n = format!("\\\\.\\pipe\\{}", fresh());
    for foreign_max in [1u32, 255] {
        let h = unsafe { CreateNamedPipeW(w(&n).as_ptr(), PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE, foreign_max, 65536, 65536, 0, null()) }; assert!(h != INVALID_HANDLE_VALUE);
        println!("foreign server, max {foreign_max}: with the flag {:?}, without {:?}", pipe(&n, true).err(), pipe(&n, false).err()); unsafe { CloseHandle(h) };
    }
}
pub fn hunt(load: u32, n: u32) {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for _ in 0..load { let s = stop.clone(); std::thread::spawn(move || while !s.load(std::sync::atomic::Ordering::Relaxed) { std::hint::black_box(0); }); }
    let (mut left, mut rounds, mut none) = (0, 0, 0); let mut all = vec![];
    for i in 0..n { let r = round("tree", 4, "both"); left += r.2; rounds += (r.2 > 0) as u32; none += r.1.is_none() as u32; all.push(r.1.unwrap_or(-1.0)); if r.2 > 0 { println!("round {i}: name gone {:?}, held ended {:?}", r.0, r.1); } }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    println!("load {load}: {n} rounds, {rounds} with processes left 100 ms after all held ones had ended ({left} processes); held ones not ended within 5 s: {none}; {}", spread(all));
}
}
fn deadline(a: &str) -> u64 { a.parse().unwrap() }
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let g = |i: usize| a[i].as_str();
    match g(0) {
        // --- roles ---
        "sleep" => std::thread::sleep(Duration::from_secs(40)),
        "exit" => std::process::exit(g(1).parse().unwrap()),
        // An endless chain: every process starts the next one and ends. All of it stops at the deadline.
        "chain" => {
            if unix() < deadline(g(1)) { let _ = Command::new(g(2)).args(["chain", g(1), g(2)]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn(); }
        }
        // Keeps starting short children, `n` threads.
        "tree" => {
            let end = deadline(g(1));
            let ts: Vec<_> = (0..g(2).parse::<u32>().unwrap()).map(|_| { let e = g(3).to_string(); std::thread::spawn(move || while unix() < end { let _ = Command::new(&e).args(["exit", "0"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn(); }) }).collect();
            for t in ts { let _ = t.join(); }
        }
        "outer-host" => a::outer_host(g(1)),
        "spawner" => a::spawner(g(1), g(2)),
        "holder" => b::holder(g(1), g(2), g(3).parse().unwrap(), g(4)),
        "holder2" => b::holder2(g(1), g(2), g(3)), "tree3" => { let e = g(3).to_string(); let end = deadline(g(1)); let mut v = std::collections::VecDeque::new(); while unix() < end { if let Ok(c) = Command::new(&e).arg("sleep").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() { v.push_back(c); } if v.len() > 12 { let mut c = v.pop_front().unwrap(); let _ = c.kill(); let _ = c.wait(); } } }
        "tree2" => b::tree2(deadline(g(1)), g(2).parse().unwrap(), g(3)),
        "client" => b::client(g(1), g(2)),
        "nest" => a::nest(), "late" => a::late(g(1)),
        // --- measurements ---
        x => {
            let guard = Job::create(None, KILL);
            assert_ne!(unsafe { AssignProcessToJobObject(guard.0.as_raw_handle(), GetCurrentProcess()) }, 0);
            std::mem::forget(guard);
            match x {
                "rights" => a::rights(), "outer" => a::outer(), "killhost" => a::killhost(), "fail" => a::fail(),
                "ending" => a::ending(), "total" => a::total(), "limit" => a::limit(), "pass" => a::pass(g(1) == "true", g(2)), "nested-seal" => a::nested_seal(), "listed" => a::listed(), "gap" => a::gap(), "order" => a::order(), "open" => a::openable(),
                "confirm" => a::confirm_race(g(1), g(2).parse().unwrap()),
                "last" => b::last(g(1) == "load"), "record" => b::record(), "pipes" => b::pipes(), "first" => b::first(), "hunt" => b::hunt(g(1).parse().unwrap(), g(2).parse().unwrap()), "escape" => b::escape(g(1).parse().unwrap(), g(2).parse().unwrap(), g(3)),
                _ => panic!("{x}"),
            }
        }
    }
}
