use super::*;
use crate::debugger::platform::windows::job::job_name;
use crate::debugger::platform::windows::job::tests::{
    Debugged, alone, has_living_member, limit_to, new_job, restrict, start_member,
};
use crate::debugger::platform::windows::process::boot_session;
use crate::debugger::platform::windows::process::tests::give_up_debugging_others;
use crate::debugger::platform::windows::test_support::{
    Member, hiding, idle_child, idle_program, quiet, system_program, wait_until,
};
use crate::debugger::types::SessionId;
use std::process::Command;
use std::sync::Condvar;
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

const LIMIT: Duration = Duration::from_secs(30);
const ADAPTER: AdapterInstanceId = AdapterInstanceId(1);
/// A number that no process has.
const NOBODY: usize = i32::MAX as usize - 3;

/// The key of a report that makes the reader panic.
pub(super) const FAIL: usize = usize::MAX;

/// What a test can do to the reader of a ledger.
#[derive(Debug, Default)]
pub(super) struct Knobs {
    paused: Mutex<bool>,
    resumed: Condvar,
    /// Reports of these processes are dropped, once each.
    lost: Mutex<Vec<usize>>,
}

impl Knobs {
    /// Waits while a test holds the reports back, and tells whether to drop this one.
    pub(super) fn holds_back(&self, pid: usize) -> bool {
        let mut paused = self.paused.lock().unwrap();
        while *paused {
            paused = self.resumed.wait(paused).unwrap();
        }
        drop(paused);
        let mut lost = self.lost.lock().unwrap();
        match lost.iter().position(|&lost| lost == pid) {
            Some(at) => {
                lost.remove(at);
                true
            }
            None => false,
        }
    }
}

/// Reports are read again once this is dropped.
struct Paused<'a>(&'a Knobs);

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        *self.0.paused.lock().unwrap() = false;
        self.0.resumed.notify_all();
    }
}

impl Ledger {
    /// Holds back the reports of new members, as a reader that is late does.
    fn pause(&self) -> Paused<'_> {
        *self.shared.test.paused.lock().unwrap() = true;
        Paused(&self.shared.test)
    }

    /// Drops the next report of `pid`, as the system may.
    fn lose(&self, pid: i32) {
        let pid = usize::try_from(pid).unwrap();
        self.shared.test.lost.lock().unwrap().push(pid);
    }

    /// Makes the reader stop as when the ledger is dropped, or panic.
    fn stop_reader(&self, panics: bool) {
        self.shared
            .post(0, if panics { FAIL } else { STOP }, 0)
            .unwrap();
    }

    fn has_stopped(&self) -> bool {
        self.shared.stopped().is_some()
    }
}

impl Watched {
    /// Reports `pid` as a new member of this job, as the system does.
    fn report(&self, pid: usize) {
        self.shared
            .post(JOB_OBJECT_MSG_NEW_PROCESS, self.key, pid)
            .unwrap();
    }

    /// How many members are held, how many reasons are kept, and how many reports were taken.
    fn counts(&self) -> (usize, usize, u64) {
        let members = self.entry.members.lock().unwrap();
        (members.held.len(), members.unclear.len(), members.offered)
    }

    /// Waits until the reader has entered `held` members and kept `unclear` reasons.
    fn until(&self, held: usize, unclear: usize) {
        let reached = wait_until(LIMIT, || {
            let (h, u, _) = self.counts();
            (h, u) == (held, unclear)
        });
        assert!(reached, "{:?}", self.counts());
    }

    /// Waits until the reader has taken `offered` reports.
    fn until_offered(&self, offered: u64) {
        assert!(
            wait_until(LIMIT, || self.counts().2 == offered),
            "{:?}",
            self.counts()
        );
    }
}

impl Tally {
    fn counts(&self) -> (usize, usize) {
        let members = self.members.lock().unwrap();
        (members.held.len(), members.unclear.len())
    }
}

/// What a ledger of these tests is about: one adapter of a session that has no files, and the match
/// of this process with itself for that adapter.
pub(in crate::debugger::platform::windows) fn bound(
    adapter: AdapterInstanceId,
) -> (Binding, SameAccount) {
    let session = SessionId::random().unwrap();
    let account = Account::current().unwrap();
    let same = SameAccount::admit(&session, adapter, &account, Ok(account.clone())).unwrap();
    let binding = Binding {
        session,
        adapter,
        nonce: Nonce::random().unwrap(),
        generation: ExecutionGeneration(1),
        boot: boot_session().unwrap(),
    };
    (binding, same)
}

fn try_watch(ledger: &Ledger, job: Job, adapter: AdapterInstanceId) -> io::Result<Watched> {
    let (binding, same) = bound(adapter);
    ledger.watch(job, binding, same)
}

fn watch(ledger: &Ledger, job: Job, adapter: AdapterInstanceId) -> Watched {
    try_watch(ledger, job, adapter).unwrap()
}

fn watched(ledger: &Ledger) -> Watched {
    watch(ledger, new_job(), ADAPTER)
}

fn try_tally(job: Job, limit: usize) -> io::Result<Tally> {
    let (binding, same) = bound(ADAPTER);
    Tally::begin(job, binding, same, limit)
}

fn after(limit: Duration) -> Instant {
    Instant::now() + limit
}

#[track_caller]
fn proven(settlement: Settlement) -> Proof {
    match settlement {
        Settlement::Proven(proof) => proof,
        Settlement::Unproven { running, unclear } => panic!("unproven: {running:?} {unclear:?}"),
    }
}

#[track_caller]
fn unproven(settlement: Settlement) -> (Vec<ProcessId>, Vec<String>) {
    match settlement {
        Settlement::Proven(proof) => panic!("proven: {proof:?}"),
        Settlement::Unproven { running, unclear } => (running, unclear),
    }
}

#[track_caller]
fn says(reasons: &[String], words: &[&str]) {
    let found = reasons
        .iter()
        .any(|reason| words.iter().all(|word| reason.contains(word)));
    assert!(found, "no reason with {words:?}: {reasons:?}");
}

/// A program that ends at once.
fn short_program() -> Command {
    let mut command = Command::new(system_program("cmd.exe"));
    command.args(["/d", "/c", "exit"]);
    command
}

/// Takes the rights of its owner away from a process with an `OWNER RIGHTS` entry (S-1-3-4), so
/// that nobody of this user may look at it, wait for it, or read its owner any more.
fn owner_rights_only(process: &impl std::os::windows::io::AsRawHandle) {
    use crate::safe_file::windows_replace::Descriptor;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};

    let mut bytes = vec![1, 0, 4, 0x80];
    bytes.extend([0; 12]);
    bytes.extend(20_u32.to_le_bytes());
    bytes.extend([2, 0, 28, 0, 1, 0, 0, 0]);
    bytes.extend([0, 0, 20, 0]);
    bytes.extend(0_u32.to_le_bytes());
    bytes.extend([1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0]);
    let descriptor = Descriptor::from_bytes(&bytes);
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

/// R2-1 of DBG1-WC-2, as DBG1-WC-3A reproduced it: a member that takes the rights of its owner
/// away, and that somebody else told to end before, is overlooked by `Job::end`. The ledger held
/// it from its start, so it waits for it, and proves the end only once it is there.
#[test]
fn a_member_that_takes_its_rights_away_after_it_was_held_is_waited_for() {
    let _hiding = hiding();
    give_up_debugging_others();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let mut debugged = Debugged::start(watched.job());
    watched.until(1, 0);
    let number = debugged.process.id().pid;
    owner_rights_only(&debugged.child);
    let denied = Process::with_number(number).unwrap_err();
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    // As a host or the editor does before the owner ends the job.
    watched.job().terminate().unwrap();
    match watched.job().end(&alone, Duration::from_secs(2)) {
        Ending::Confirmed => eprintln!("R2-1: Job::end confirmed while the member ran"),
        other => eprintln!("not observed: Job::end overlooking the member ({other:?})"),
    }

    let started = Instant::now();
    let (running, _) = unproven(watched.settle(&alone, after(Duration::from_secs(2))));
    assert!(started.elapsed() < LIMIT);
    let running = running
        .iter()
        .map(|process| process.pid)
        .collect::<Vec<_>>();
    assert_eq!(running, [number]);
    assert!(!debugged.process.has_ended().unwrap());

    debugged.let_end();
    let proof = proven(watched.settle(&alone, after(LIMIT)));
    assert_eq!(proof.prover(), Prover::Owner);
    assert_eq!((proof.adapter(), proof.members()), (ADAPTER, 1));
    assert_eq!(
        proof.is_verified(),
        bound(ADAPTER).1.support() == Support::Standard
    );
}

/// A member that took its rights away before the ledger could hold it: its end cannot be told,
/// also after it has ended.
#[test]
fn a_member_that_could_not_be_held_keeps_the_end_unproven() {
    let _hiding = hiding();
    give_up_debugging_others();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let paused = ledger.pause();
    let member = Member::start(watched.job(), &idle_program());
    let number = member.process.id().pid;
    restrict(&member.with_every_right(), None);
    drop(paused);
    watched.until(0, 1);
    watched.job().terminate().unwrap();
    assert!(member.process.wait(LIMIT).unwrap());

    let (_, unclear) = unproven(watched.settle(&alone, after(LIMIT)));
    says(&unclear, &[&format!("process {number} "), "cannot be held"]);
}

/// The system may drop a report. A member that the ledger never heard of keeps the end unproven,
/// although it has ended.
#[test]
fn a_lost_report_keeps_the_end_unproven() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let paused = ledger.pause();
    let member = Member::start(watched.job(), &idle_program());
    ledger.lose(member.process.id().pid);
    drop(paused);

    let started = Instant::now();
    let limit = Duration::from_secs(1);
    let (_, unclear) = unproven(watched.settle(&alone, after(limit)));
    assert!(started.elapsed() >= limit && started.elapsed() < LIMIT);
    says(&unclear, &["counted 1", "heard of only 0"]);
    assert!(member.process.has_ended().unwrap());
}

/// A report that comes again enters nothing new.
#[test]
fn a_repeated_report_is_counted_once() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let member = Member::start(watched.job(), &idle_program());
    watched.until(1, 0);
    let number = usize::try_from(member.process.id().pid).unwrap();
    watched.report(number);
    watched.report(number);
    watched.until_offered(3);
    assert_eq!(watched.counts(), (1, 0, 3));

    let proof = proven(watched.settle(&alone, after(LIMIT)));
    assert_eq!(proof.members(), 1);
}

/// As many reports as members, but one of them twice and another one never: counting reports
/// would take that for complete.
#[test]
fn a_repeated_report_does_not_make_up_for_a_lost_one() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let paused = ledger.pause();
    let lost = Member::start(watched.job(), &idle_program());
    let twice = Member::start(watched.job(), &idle_program());
    ledger.lose(lost.process.id().pid);
    drop(paused);
    watched.until(1, 0);
    watched.report(usize::try_from(twice.process.id().pid).unwrap());
    watched.until_offered(2);

    let (_, unclear) = unproven(watched.settle(&alone, after(Duration::from_secs(1))));
    says(&unclear, &["counted 2", "heard of only 1"]);
}

/// A reported number that another process has now, or that nothing has, is no ended member.
#[test]
fn a_number_that_another_process_has_is_not_an_ended_member() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let _member = Member::start(watched.job(), &idle_program());
    watched.until(1, 0);
    let this = std::process::id() as usize;
    watched.report(this);
    watched.report(NOBODY);
    watched.until(1, 2);

    let (_, unclear) = unproven(watched.settle(&alone, after(LIMIT)));
    says(&unclear, &[&format!("process {this} "), "outside the job"]);
    says(
        &unclear,
        &[&format!("process {NOBODY} "), "had ended before"],
    );
}

/// The same with a real member that ended, and that nobody held, before its report was read: it
/// has ended, but nothing tells that it was this one.
#[test]
fn a_member_that_was_gone_before_it_was_held_is_not_counted() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let paused = ledger.pause();
    let member = Member::start(watched.job(), &short_program());
    let id = member.process.id();
    assert!(member.process.wait(LIMIT).unwrap());
    drop(member);
    // Nobody holds it any more, so the system lets go of it soon.
    let gone = wait_until(
        LIMIT,
        || !matches!(Process::with_number(id.pid), Ok(Some(process)) if process.id() == id),
    );
    assert!(gone);
    drop(paused);
    watched.until(0, 1);

    let (_, unclear) = unproven(watched.settle(&alone, after(LIMIT)));
    says(&unclear, &[&format!("process {} ", id.pid)]);
}

/// The jobs of one ledger have their own keys: a report about one is never taken for another.
#[test]
fn the_jobs_of_one_ledger_are_kept_apart() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let first = watch(&ledger, new_job(), AdapterInstanceId(1));
    let second = watch(&ledger, new_job(), AdapterInstanceId(2));
    let of_first = Member::start(first.job(), &idle_program());
    let _of_second = Member::start(second.job(), &idle_program());
    first.until(1, 0);
    second.until(1, 0);
    // The second job hears of a member of the first one.
    second.report(usize::try_from(of_first.process.id().pid).unwrap());
    second.until(1, 1);

    let proof = proven(first.settle(&alone, after(LIMIT)));
    assert_eq!(
        (proof.adapter(), proof.members()),
        (AdapterInstanceId(1), 1)
    );
    let (_, unclear) = unproven(second.settle(&alone, after(LIMIT)));
    says(&unclear, &["outside the job"]);
}

/// A ledger whose reader stopped hears of nothing, so it proves nothing and watches no new job.
#[test]
fn a_ledger_whose_reader_stopped_proves_nothing() {
    let _quiet = quiet();
    for panics in [false, true] {
        let ledger = Ledger::start().unwrap();
        let watched = watched(&ledger);
        let _member = Member::start(watched.job(), &idle_program());
        watched.until(1, 0);
        ledger.stop_reader(panics);
        assert!(wait_until(LIMIT, || ledger.has_stopped()));

        let (_, unclear) = unproven(watched.settle(&alone, after(LIMIT)));
        let reason = if panics { "unexpectedly" } else { "closed" };
        says(&unclear, &[reason]);
        assert!(try_watch(&ledger, new_job(), AdapterInstanceId(2)).is_err());
    }
}

/// More members than a ledger holds: nothing is proved.
#[test]
fn a_full_ledger_proves_nothing() {
    let _quiet = quiet();
    let ledger = Ledger::with_limit(1).unwrap();
    let watched = watched(&ledger);
    let _first = Member::start(watched.job(), &idle_program());
    let _second = Member::start(watched.job(), &idle_program());
    watched.until(1, 1);
    let (_, unclear) = unproven(watched.settle(&alone, after(LIMIT)));
    says(&unclear, &["more than 1 processes"]);

    let mut tally = try_tally(new_job(), 1).unwrap();
    let _first = Member::start(tally.job(), &idle_program());
    let _second = Member::start(tally.job(), &idle_program());
    tally.look();
    assert_eq!(tally.counts(), (1, 1));
    let (_, unclear) = unproven(tally.settle(after(LIMIT)));
    says(&unclear, &["more than 1 processes"]);
}

/// The count of the job decides, and one that is too large, too small, or missing proves nothing,
/// also if it was right before. Nor does an end of the job that was not confirmed. How long that end
/// takes depends on the whole system, so it gets ample time wherever the reason is about the count.
#[test]
fn counts_that_differ_or_are_unknown_prove_nothing() {
    use std::cmp::Ordering::{Equal, Greater, Less};

    assert_eq!(compare(0, 0), Equal);
    assert_eq!(compare(1, 0), Greater);
    assert_eq!(compare(0, 1), Less);
    assert_eq!(compare(u32::MAX as usize, u32::MAX), Equal);
    assert_eq!(compare(usize::MAX, u32::MAX), Greater);

    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let _member = Member::start(watched.job(), &idle_program());
    watched.until(1, 0);
    let short = Duration::from_millis(300);
    // A member that is missing is waited for until the deadline, so this one is short. Whether the
    // end of the job left time to say so is not certain then, only that nothing is proved. What is
    // said is asked for below.
    let _ = unproven(watched.settle_by(&alone, after(short), &|_| Ok(2)));
    let (_, unclear) = unproven(watched.settle_by(&alone, after(LIMIT), &|_| Ok(0)));
    says(&unclear, &["holds 1", "counted only 0"]);
    let failing = |_: &Job| Err(io::Error::other("no count"));
    let (_, unclear) = unproven(watched.settle_by(&alone, after(LIMIT), &failing));
    says(&unclear, &["cannot tell how many", "no count"]);
    // A count that changes after it matched, and one that cannot be told any more then.
    let calls = std::cell::Cell::new(0);
    let changing = |job: &Job| {
        calls.set(calls.get() + 1);
        job.total_processes()
            .map(|count| count + u32::from(calls.get() > 1))
    };
    let (_, unclear) = unproven(watched.settle_by(&alone, after(LIMIT), &changing));
    assert_eq!(calls.get(), 2);
    says(&unclear, &["instead of 1 meanwhile"]);
    calls.set(0);
    let vanishing = |job: &Job| {
        calls.set(calls.get() + 1);
        match calls.get() {
            1 => job.total_processes(),
            _ => Err(io::Error::other("no count any more")),
        }
    };
    let (_, unclear) = unproven(watched.settle_by(&alone, after(LIMIT), &vanishing));
    assert_eq!(calls.get(), 2);
    says(&unclear, &["cannot tell how many", "no count any more"]);
    // Somebody may start processes again: no proof either.
    let (_, unclear) =
        unproven(watched.settle_by(&|| Ok(false), after(short), &Job::total_processes));
    says(&unclear, &["may still start processes"]);
    // Also not if nobody does any more right after the end of the job was given up: an end that was
    // not confirmed is not made up for by what is found out afterwards, which is not asked for.
    let concluding = std::cell::Cell::new(false);
    let starts = || Ok(concluding.get());
    let counting = |job: &Job| {
        concluding.set(true);
        job.total_processes()
    };
    let (_, unclear) = unproven(watched.settle_by(&starts, after(short), &counting));
    assert!(!concluding.get());
    says(&unclear, &["may still start processes"]);

    let proof = proven(watched.settle(&alone, after(LIMIT)));
    assert_eq!(proof.members(), 1);

    // The member that is missing, once the end of the job was confirmed, as it just was: it is
    // waited for until the deadline, and what is said then is always the same, since the count is
    // looked at once at least, however little time is left.
    for limit in [Duration::ZERO, Duration::from_millis(50)] {
        let sources = Sources {
            job: watched.job(),
            members: &watched.entry.members,
            nobody_starts: &alone,
            counted: &|_| Ok(2),
            deaf: &|| watched.shared.stopped(),
            may_hear_more: true,
        };
        let started = Instant::now();
        let Err(unproved) = conclude(&sources, after(limit)) else {
            panic!("proved with {limit:?}");
        };
        assert!(started.elapsed() >= limit);
        assert!(unproved.running.is_empty());
        says(&unproved.unclear, &["counted 2", "heard of only 1"]);
    }
}

/// A counter of a ledger that would overflow keeps everything unproven.
#[test]
fn a_counter_that_overflows_proves_nothing() {
    let mut members = Members::new(MEMBER_LIMIT);
    members.offered = u64::MAX;
    members.offer_failed("one more".into());
    let Verdict::Never(reasons) = members.judge(Ok(0)) else {
        panic!("a proof is still possible");
    };
    says(&reasons, &["more reports than it can"]);
    // Reasons beyond those that are kept are counted.
    let mut members = Members::new(MEMBER_LIMIT);
    for number in 0..REASONS + 3 {
        members.unclear(format!("reason {number}"));
    }
    assert_eq!(members.reasons().last().unwrap(), "and 3 more");
}

/// The time that is given is kept, also for an end that never comes.
#[test]
fn an_end_that_does_not_come_is_given_up_in_time() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let mut debugged = Debugged::start(watched.job());
    watched.until(1, 0);
    let limit = Duration::from_millis(800);
    let started = Instant::now();
    let (running, _) = unproven(watched.settle(&alone, after(limit)));
    let took = started.elapsed();
    assert!(
        took >= limit && took < limit + Duration::from_secs(5),
        "{took:?}"
    );
    assert_eq!(
        running
            .iter()
            .map(|process| process.pid)
            .collect::<Vec<_>>(),
        [debugged.process.id().pid]
    );
    debugged.let_end();
    let _ = proven(watched.settle(&alone, after(LIMIT)));
}

/// Members that keep starting processes while the job is closed and ended: whatever comes of it,
/// a proof means that nothing of the job runs.
#[test]
fn members_that_keep_starting_processes_are_proved_only_once_nothing_runs() {
    let _quiet = quiet();
    let (mut proved, mut not) = (0, 0);
    for _ in 0..3 {
        let ledger = Ledger::start().unwrap();
        let watched = watched(&ledger);
        let mut member = start_member(watched.job());
        member.tell("busy");
        member.expect("busy");
        std::thread::sleep(Duration::from_millis(200));
        match watched.settle(&alone, after(LIMIT)) {
            Settlement::Proven(proof) => {
                assert!(!has_living_member(watched.job()));
                assert!(proof.members() > 1);
                proved += 1;
            }
            Settlement::Unproven { running, unclear } => {
                eprintln!("unproven: {running:?} {unclear:?}");
                not += 1;
            }
        }
    }
    eprintln!("members that keep starting processes: proved {proved}, not proved {not}");
}

/// The owner watches only a job that it has just made and that nothing has joined. The host
/// begins before it starts anything.
#[test]
fn only_a_new_job_is_watched() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let name = job_name(&SessionId::random().unwrap(), ADAPTER);
    let _made = Job::create(&name).unwrap();
    let opened = Job::open(&name).unwrap().unwrap();
    let error = try_watch(&ledger, opened, ADAPTER).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

    let job = new_job();
    let _member = Member::start(&job, &idle_program());
    let error = try_watch(&ledger, job, ADAPTER).unwrap_err();
    assert!(
        error.to_string().contains("before it was watched"),
        "{error}"
    );
    let job = new_job();
    let _member = Member::start(&job, &idle_program());
    let error = try_tally(job, MEMBER_LIMIT).unwrap_err();
    assert!(
        error.to_string().contains("before the host held any"),
        "{error}"
    );
    // A job that was refused is not watched.
    assert!(ledger.shared.lock().jobs.is_empty());
}

/// A host finds the same process as what it started, as what was recorded, and in the list of
/// the job. It holds it once.
#[test]
fn a_process_that_a_host_finds_on_several_ways_is_held_once() {
    let _quiet = quiet();
    let mut tally = try_tally(new_job(), MEMBER_LIMIT).unwrap();
    let (suspended, member) = Member::suspended(tally.job(), &idle_program());
    tally.hold(&member.process);
    tally.hold_recorded(member.process.id());
    suspended.resume().unwrap();
    tally.look();
    tally.look();
    assert_eq!(tally.counts(), (1, 0));

    let proof = proven(tally.settle(after(LIMIT)));
    assert_eq!(proof.prover(), Prover::Host);
    assert_eq!((proof.adapter(), proof.members()), (ADAPTER, 1));
}

/// A member that a host never saw: it started and ended between two looks.
#[test]
fn a_host_that_missed_a_member_proves_nothing() {
    let _quiet = quiet();
    let mut tally = try_tally(new_job(), MEMBER_LIMIT).unwrap();
    let member = Member::start(tally.job(), &short_program());
    assert!(member.process.wait(LIMIT).unwrap());
    // A process that has ended can stay in the list of the job for a moment.
    assert!(wait_until(LIMIT, || tally
        .job()
        .member_numbers()
        .unwrap()
        .is_empty()));
    tally.look();
    assert_eq!(tally.counts(), (0, 0));
    let (_, unclear) = unproven(tally.settle(after(LIMIT)));
    says(&unclear, &["counted 1", "heard of only 0"]);
    // A recorded process that is gone before the host holds it.
    let mut tally = try_tally(new_job(), MEMBER_LIMIT).unwrap();
    let member = Member::start(tally.job(), &short_program());
    let id = member.process.id();
    assert!(member.process.wait(LIMIT).unwrap());
    drop(member);
    assert!(wait_until(LIMIT, || Process::find(id).unwrap().is_none()));
    tally.hold_recorded(id);
    let (_, unclear) = unproven(tally.settle(after(LIMIT)));
    says(&unclear, &["was recorded", "had ended before"]);
}

/// A host also waits for a member that takes its rights away after it was held.
#[test]
fn a_host_waits_for_a_member_that_takes_its_rights_away() {
    let _hiding = hiding();
    give_up_debugging_others();
    let mut tally = try_tally(new_job(), MEMBER_LIMIT).unwrap();
    let mut debugged = Debugged::start(tally.job());
    tally.look();
    assert_eq!(tally.counts(), (1, 0));
    owner_rights_only(&debugged.child);
    tally.job().terminate().unwrap();
    let (running, _) = unproven(tally.settle(after(Duration::from_secs(1))));
    assert_eq!(
        running
            .iter()
            .map(|process| process.pid)
            .collect::<Vec<_>>(),
        [debugged.process.id().pid]
    );
    debugged.let_end();
    let _ = proven(tally.settle(after(LIMIT)));
}

/// O-1 of DBG1_WC3B1_REVIEW_R1.md, on the way that a proof is made: once `Job::end` has confirmed
/// and every member is held and has ended, the job is looked at once more. A job that refuses new
/// members no more, or a host that may start processes again, proves nothing.
#[test]
fn the_last_look_before_a_proof_is_made_on_the_way_to_it() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    // Somebody with a handle to the job lets members join again, after the end closed it.
    let watched = watched(&ledger);
    let member = Member::start(watched.job(), &idle_program());
    watched.until(1, 0);
    let opened = std::cell::Cell::new(false);
    let reopening = |job: &Job| {
        if member.process.has_ended().unwrap() && !opened.replace(true) {
            limit_to(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
        }
        job.total_processes()
    };
    let (_, unclear) = unproven(watched.settle_by(&alone, after(LIMIT), &reopening));
    assert!(opened.get());
    says(&unclear, &["does not refuse new members"]);

    // The host of the adapter may start processes again once the end has confirmed.
    let watched = self::watched(&ledger);
    let member = Member::start(watched.job(), &idle_program());
    watched.until(1, 0);
    let concluding = std::cell::Cell::new(false);
    let starts = || Ok(!concluding.get());
    let counting = |job: &Job| {
        concluding.set(true);
        job.total_processes()
    };
    let (_, unclear) = unproven(watched.settle_by(&starts, after(LIMIT), &counting));
    assert!(member.process.has_ended().unwrap());
    says(&unclear, &["may still start processes"]);

    // A host's tally looks at its job in the same way.
    let mut tally = try_tally(new_job(), MEMBER_LIMIT).unwrap();
    let member = Member::start(tally.job(), &idle_program());
    tally.look();
    let opened = std::cell::Cell::new(false);
    let reopening = |job: &Job| {
        if !opened.replace(true) {
            limit_to(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
        }
        job.total_processes()
    };
    let (_, unclear) = unproven(tally.settle_by(after(LIMIT), &reopening));
    assert!(member.process.has_ended().unwrap());
    says(&unclear, &["does not refuse new members"]);
}

/// S-2 and S-3 of DBG1_WC3B1_REVIEW_R1.md: a ledger takes only the match of accounts that was made
/// for its own session and adapter, and a host opens only the job that belongs to its binding. Its
/// proof carries that binding.
#[test]
fn a_ledger_is_bound_to_one_job_from_its_start() {
    let _quiet = quiet();
    let (binding, same) = bound(ADAPTER);
    let account = Account::current().unwrap();
    let other_adapter = SameAccount::admit(
        &binding.session,
        AdapterInstanceId(2),
        &account,
        Ok(account.clone()),
    )
    .unwrap();
    let (_, other_session) = bound(ADAPTER);
    let made = Job::create(&binding.job()).unwrap();
    for other in [&other_adapter, &other_session] {
        let error = Tally::open(binding.clone(), other.clone()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        let ledger = Ledger::start().unwrap();
        let error = ledger
            .watch(new_job(), binding.clone(), other.clone())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
    }
    // The job of another adapter is not there, and nothing else is opened in its place.
    let (missing, missing_same) = bound(AdapterInstanceId(2));
    assert!(Tally::open(missing, missing_same).unwrap().is_none());

    let mut tally = Tally::open(binding.clone(), same).unwrap().unwrap();
    let member = Member::start(&made, &idle_program());
    tally.look();
    assert_eq!(tally.counts(), (1, 0));
    let proof = proven(tally.settle(after(LIMIT)));
    assert!(member.process.has_ended().unwrap());
    assert_eq!(proof.binding(), &binding);
    assert_eq!(proof.members(), 1);
    assert!(proof.is_in_time());
}

/// O-4 of DBG1_WC3B1_REVIEW_R1.md: a host takes only a job that has the limits that its owner gives
/// it. One that lets processes leave, or that was closed already, is refused before anything runs.
#[test]
fn a_host_takes_only_a_job_as_its_owner_made_it() {
    let _quiet = quiet();
    let job = new_job();
    limit_to(
        &job,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    );
    let error = try_tally(job, MEMBER_LIMIT).unwrap_err();
    says(&[error.to_string()], &["other limits"]);
    let job = new_job();
    job.close().unwrap();
    let error = try_tally(job, MEMBER_LIMIT).unwrap_err();
    says(&[error.to_string()], &["other limits"]);
    let job = new_job();
    limit_to(&job, 0);
    assert!(try_tally(job, MEMBER_LIMIT).is_err());
}

/// S-6 of DBG1_WC3B1_REVIEW_R1.md: the end of a job has one deadline. While a member runs, nothing
/// is proved however short it is, and the end gives up close to it. A proof that is made only after
/// it is still a proof, and says that it is late.
#[test]
fn the_end_of_a_job_keeps_to_one_deadline() {
    let _hiding = hiding();
    give_up_debugging_others();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let mut debugged = Debugged::start(watched.job());
    watched.until(1, 0);
    // Somebody else tells it to end, and its debugger keeps it from ending.
    watched.job().terminate().unwrap();
    for limit in [
        Duration::ZERO,
        Duration::from_millis(1),
        Duration::from_millis(300),
    ] {
        let started = Instant::now();
        let (running, _) = unproven(watched.settle(&alone, after(limit)));
        let took = started.elapsed();
        assert_eq!(running.len(), 1, "{limit:?}");
        assert!(took < limit + Duration::from_secs(5), "{limit:?}: {took:?}");
    }
    debugged.let_end();
    drop(watched);

    let proof = proven(self::watched(&ledger).settle_late(&alone, LIMIT));
    assert!(!proof.is_in_time());
    let proof = proven(self::watched(&ledger).settle(&alone, after(LIMIT)));
    assert!(proof.is_in_time());

    // The proof keeps to the deadline that the whole end was given, not to one that begins once the
    // job has ended: the end takes half of it here, and the count comes after it. A busy system may
    // leave no time to confirm the end, and then nothing is proved, for that reason.
    let watched = self::watched(&ledger);
    let limit = Duration::from_millis(300);
    let deadline = after(limit);
    let asked = std::cell::Cell::new(false);
    let slowly = || {
        if !asked.replace(true) {
            std::thread::sleep(limit / 2);
        }
        Ok(true)
    };
    let late = |job: &Job| {
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        job.total_processes()
    };
    match watched.settle_by(&slowly, deadline, &late) {
        Settlement::Proven(proof) => assert!(!proof.is_in_time()),
        Settlement::Unproven { running, unclear } => {
            assert!(running.is_empty(), "{running:?}");
            says(&unclear, &["there was no time for another look"]);
        }
    }
}

/// From the review R1 of DBG1-WC-3B-1 (O-2): what a job inside the watched one starts is a member
/// of the watched one too, and is counted and proved with it.
#[test]
fn a_member_of_a_job_inside_the_job_is_held_and_counted() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let watched = watched(&ledger);
    let inner = new_job();
    let (suspended, member) = Member::suspended(watched.job(), &idle_child());
    let handle = member.with_every_right();
    // SAFETY: plain system call on open handles.
    let assigned = unsafe {
        windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
            inner.handle().as_raw_handle(),
            handle.as_raw_handle(),
        )
    };
    assert_ne!(assigned, 0, "{}", io::Error::last_os_error());
    suspended.resume().unwrap();
    // The command interpreter and what it starts.
    watched.until(2, 0);
    let proof = proven(watched.settle(&alone, after(LIMIT)));
    assert_eq!(proof.members(), 2);
    assert!(member.process.has_ended().unwrap());
}

/// From the review R1 of DBG1-WC-3B-1 (O-2): once a job is not watched any more, what is still
/// reported about it changes nothing, also if it is reported under its old key, and the ledger
/// goes on with the next job.
#[test]
fn reports_about_a_job_that_is_not_watched_any_more_change_nothing() {
    let _quiet = quiet();
    let ledger = Ledger::start().unwrap();
    let name = job_name(&SessionId::random().unwrap(), ADAPTER);
    let first = watch(&ledger, Job::create(&name).unwrap(), ADAPTER);
    let still = Job::open(&name).unwrap().unwrap();
    let key = first.key;
    drop(first);
    let member = Member::start(&still, &idle_program());
    for _ in 0..2 {
        ledger
            .shared
            .post(JOB_OBJECT_MSG_NEW_PROCESS, key, NOBODY)
            .unwrap();
    }
    let next = watched(&ledger);
    let other = Member::start(next.job(), &idle_program());
    next.until(1, 0);
    let proof = proven(next.settle(&alone, after(LIMIT)));
    assert_eq!(proof.members(), 1);
    assert!(other.process.has_ended().unwrap());
    assert!(!ledger.has_stopped());
    still.terminate().unwrap();
    assert!(member.process.wait(LIMIT).unwrap());
}

/// From the review R1 of DBG1-WC-3B-1 (O-2): a member that a host could not hold, because it took
/// its rights away before, keeps the end unproved, also after it has ended.
#[test]
fn a_member_that_a_host_could_not_hold_keeps_the_end_unproven() {
    let _hiding = hiding();
    let mut tally = try_tally(new_job(), MEMBER_LIMIT).unwrap();
    let (suspended, member) = Member::suspended(tally.job(), &idle_program());
    restrict(&member.with_every_right(), None);
    tally.look();
    assert_eq!(tally.counts(), (0, 1));
    drop(suspended);
    assert!(member.process.wait(LIMIT).unwrap());
    // Once nothing holds it any more, `Job::end` alone would confirm.
    let id = member.process.id();
    drop(member);
    assert!(wait_until(LIMIT, || matches!(Process::find(id), Ok(None))));
    let (_, unclear) = unproven(tally.settle(after(LIMIT)));
    says(&unclear, &["cannot be held"]);
}
