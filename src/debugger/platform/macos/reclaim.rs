//! Which recorded processes of an adapter are left.
//!
//! This only looks. The records are written while each process is known to exist: the
//! adapter by its host, the program by the launch hook, the debug server by the guard.
//! Every process is in one of three states: it is known to run, it is known not to (gone, or
//! ended and only left in the process table), or nothing is known. The last one is never
//! taken for one of the others.

use std::io;
use std::time::{Duration, Instant, SystemTime};

use super::process::{self, Found};
use crate::debugger::bridge::{
    self, AdapterProcess, Failed, GenerationRequest, GuardRecord, Launched, Left, ProcessId, Ready,
};
use crate::debugger::store::SessionDir;
use crate::debugger::types::AdapterInstanceId;

pub(super) const POLL: Duration = Duration::from_millis(20);

/// How long an ended process may take to leave the process table after everything else did.
const ZOMBIE_GRACE: Duration = Duration::from_millis(500);

/// What was found of the processes of an adapter.
#[derive(Debug, Default)]
pub(in crate::debugger) struct Remaining {
    /// Programs of the session that run. Each leads its process group.
    pub(super) programs: Vec<ProcessId>,
    /// Other recorded processes that run.
    pub(super) others: Vec<ProcessId>,
    /// What still runs in the process groups of programs that ended.
    orphans: Vec<ProcessId>,
    /// Processes that ended but are still in the process table. They run no code.
    pub(super) zombies: Vec<ProcessId>,
    /// Generations that were answered but left no record of what came of it.
    pub(super) in_flight: Vec<u32>,
    /// Lookups that failed or told nothing. Another look can tell more.
    unknown: Vec<String>,
    /// What no later look can settle, for example a record that cannot be read.
    pub(super) unclear: Vec<String>,
}

impl Remaining {
    /// Nothing runs any more. Only zombies can be left.
    pub(in crate::debugger) fn is_gone(&self) -> bool {
        self.is_settled() && self.in_flight.is_empty() && self.unclear.is_empty()
    }

    /// Something of the session is known to run.
    pub(in crate::debugger) fn runs(&self) -> bool {
        !self.programs.is_empty() || !self.others.is_empty() || !self.orphans.is_empty()
    }

    /// Waiting longer cannot change the answer.
    pub(in crate::debugger) fn is_settled(&self) -> bool {
        !self.runs() && self.unknown.is_empty()
    }

    pub(in crate::debugger) fn zombies(&self) -> &[ProcessId] {
        &self.zombies
    }

    pub(in crate::debugger) fn describe(&self) -> String {
        let mut parts = Vec::new();
        let recorded = self.programs.iter().chain(&self.others).collect::<Vec<_>>();
        for (what, processes) in [
            ("still running", recorded),
            (
                "left running by a program that ended",
                self.orphans.iter().collect(),
            ),
        ] {
            let numbers = processes
                .iter()
                .map(|process| process.pid.to_string())
                .collect::<Vec<_>>();
            if !numbers.is_empty() {
                parts.push(format!("{what}: process {}", numbers.join(", ")));
            }
        }
        if !self.in_flight.is_empty() {
            parts.push("the debugger ended while it was starting the program".into());
        }
        parts.extend(self.unknown.iter().chain(&self.unclear).cloned());
        parts.join("; ")
    }

    /// What the host of the adapter records. Everything else can be looked up again.
    pub(super) fn left(&self) -> Left {
        Left {
            reclaimed: self.is_gone(),
            zombies: self.zombies.clone(),
            running: [&self.programs, &self.others, &self.orphans]
                .into_iter()
                .flatten()
                .copied()
                .collect(),
            unclear: self.unclear.clone(),
        }
    }

    /// Adds `process` if it is not gone.
    pub(super) fn look_at(&mut self, process: ProcessId, is_program: bool) {
        match process::find(process.pid) {
            Ok(Some(found)) if found.id == process => self.found(found, is_program),
            Ok(_) => {}
            Err(error) => self.unknown.push(error.to_string()),
        }
    }

    fn found(&mut self, found: Found, is_program: bool) {
        let list = match (found.ended, is_program) {
            (true, _) => &mut self.zombies,
            (false, true) => &mut self.programs,
            (false, false) => &mut self.others,
        };
        list.push(found.id);
    }

    fn knows(&self, process: ProcessId) -> bool {
        [&self.programs, &self.others, &self.orphans, &self.zombies]
            .iter()
            .any(|list| list.contains(&process))
    }

    /// Looks at the group of a program that does not run any more.
    fn look_at_group(&mut self, group: i32) {
        match process::group_members(group) {
            Ok(members) => {
                for member in members {
                    if !self.knows(member.id) {
                        let list = match member.ended {
                            true => &mut self.zombies,
                            false => &mut self.orphans,
                        };
                        list.push(member.id);
                    }
                }
            }
            Err(error) => self.unknown.push(error.to_string()),
        }
    }
}

/// Looks up every process recorded for `adapter`, and those of `more`. The adapter itself is
/// included unless its host already waited for it.
pub(in crate::debugger) fn remaining(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    include_adapter: bool,
    more: &[ProcessId],
) -> Remaining {
    let mut remaining = Remaining::default();
    if include_adapter {
        match directory
            .adapters
            .read::<AdapterProcess>(&bridge::numbered(adapter.0, "process"))
        {
            Ok(Some(record)) => remaining.look_at(record.process, false),
            Ok(None) => remaining
                .unclear
                .push("the debug adapter left no record".into()),
            Err(error) => remaining.unclear.push(error.to_string()),
        }
    }
    match directory.generations.names() {
        Ok(names) => {
            for number in bridge::numbers(&names, "request.json") {
                if let Err(error) = inspect(directory, adapter, number, &mut remaining) {
                    remaining.unclear.push(error.to_string());
                }
            }
        }
        Err(error) => remaining.unclear.push(error.to_string()),
    }
    for &process in more {
        if !remaining.knows(process) {
            remaining.look_at(process, false);
        }
    }
    remaining
}

/// What the records say about the program of one generation.
enum Program {
    /// Its identity was recorded while it existed.
    Known(ProcessId),
    /// It ended before it could be identified; this was its number.
    Numbered(i32),
    /// Nothing tells whether it was created.
    Unrecorded,
}

fn inspect(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    number: u32,
    remaining: &mut Remaining,
) -> io::Result<()> {
    let files = &directory.generations;
    let name = |kind| bridge::numbered(number, kind);
    let Some(request) = files.read::<GenerationRequest>(&name("request"))? else {
        return Ok(());
    };
    if request.adapter != adapter {
        return Ok(());
    }
    // Without a permission that matches the request, the hook creates no process.
    let allowed = files
        .read::<Ready>(&name("ready"))?
        .is_some_and(|ready| ready.nonce == request.nonce && ready.answer.permits());
    if !allowed {
        return Ok(());
    }
    let launched = files
        .read::<Launched>(&name("launched"))?
        .filter(|launched| launched.nonce == request.nonce);
    let failed = files
        .read::<Failed>(&name("failed"))?
        .filter(|failed| failed.nonce == request.nonce);
    let program = match (launched, failed) {
        (Some(launched), _) => Program::Known(launched.process),
        (None, Some(failed)) if !failed.launched => return Ok(()),
        (None, Some(failed)) => match (failed.process, failed.pid) {
            (Some(process), _) => Program::Known(process),
            (None, Some(pid)) if pid > 0 => Program::Numbered(pid),
            _ => Program::Unrecorded,
        },
        (None, None) => Program::Unrecorded,
    };
    match program {
        Program::Known(process) => inspect_program(process, remaining),
        Program::Numbered(pid) => inspect_number(pid, remaining),
        Program::Unrecorded => remaining.in_flight.push(number),
    }
    if let Some(guard) = files
        .read::<GuardRecord>(&name("guard"))?
        .filter(|guard| guard.nonce == request.nonce)
    {
        remaining.look_at(guard.debug_server, false);
    }
    Ok(())
}

fn inspect_program(program: ProcessId, remaining: &mut Remaining) {
    match process::find(program.pid) {
        Ok(Some(found)) if found.id == program => {
            remaining.found(found, true);
            if found.ended {
                remaining.look_at_group(program.pid);
            }
        }
        // The system gives no process the number of a group that still exists, so a new
        // process with this number means that the group was empty before.
        Ok(Some(_)) => {}
        Ok(None) => remaining.look_at_group(program.pid),
        Err(error) => remaining.unknown.push(error.to_string()),
    }
}

/// Like [`inspect_program`], but nothing tells the program from a later process that got the
/// same number.
fn inspect_number(pid: i32, remaining: &mut Remaining) {
    match process::find(pid) {
        Ok(Some(found)) if !found.ended => remaining.unknown.push(format!(
            "process {pid} runs, and it is not known whether it is the program"
        )),
        Ok(found) => {
            remaining.zombies.extend(found.map(|found| found.id));
            remaining.look_at_group(pid);
        }
        Err(error) => remaining.unknown.push(error.to_string()),
    }
}

/// How much is left of the time that the owner gives the launch of these generations: `limit`
/// from when it wrote its answer (`Limits::launch`), so an end does not start that time anew
/// (R3-1 of DBG1_REVIEW_R3.md). Nothing when the time of an answer cannot be read or lies
/// ahead. A clock that was set back after an answer can lengthen what is left, but never beyond
/// `limit` from now; the host and the owner each ask only once.
pub(super) fn launch_time_left(
    directory: &SessionDir,
    generations: &[u32],
    limit: Duration,
) -> Duration {
    let now = SystemTime::now();
    generations
        .iter()
        .filter_map(|&number| {
            let answered = directory
                .generations
                .modified(&bridge::numbered(number, "ready"))
                .ok()?;
            Some(limit.saturating_sub(now.duration_since(answered).ok()?))
        })
        .max()
        .unwrap_or(Duration::ZERO)
}

/// The same for the generations of `adapter` that are still being launched. `None` when none is,
/// and nothing when the time is over or cannot be told.
pub(in crate::debugger) fn launch_left(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    limit: Duration,
) -> Option<Duration> {
    let in_flight = remaining(directory, adapter, false, &[]).in_flight;
    (!in_flight.is_empty()).then(|| launch_time_left(directory, &in_flight, limit))
}

/// Looks until nothing runs any more, or until `limit`. What has ended gets a moment to leave
/// the process table. `act` is called while something is left, with the time since the start.
pub(super) fn wait(
    limit: Duration,
    mut look: impl FnMut() -> Remaining,
    mut act: impl FnMut(&Remaining, Duration),
) -> Remaining {
    let started = Instant::now();
    let mut quiet = None;
    loop {
        let remaining = look();
        let elapsed = started.elapsed();
        if remaining.is_settled() {
            let quiet = *quiet.get_or_insert(elapsed);
            if remaining.zombies.is_empty() || elapsed - quiet >= ZOMBIE_GRACE {
                return remaining;
            }
        } else {
            quiet = None;
            act(&remaining, elapsed);
        }
        if elapsed >= limit {
            return remaining;
        }
        std::thread::sleep(POLL);
    }
}

/// Waits until nothing recorded for `adapter` runs, or until `limit`.
pub(in crate::debugger) fn wait_until_gone(
    directory: &SessionDir,
    adapter: AdapterInstanceId,
    more: &[ProcessId],
    limit: Duration,
) -> Remaining {
    wait(
        limit,
        || remaining(directory, adapter, true, more),
        |_, _| {},
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debugger::bridge::{FileReference, Grant, ReadyAnswer};
    use crate::debugger::store::Store;
    use crate::debugger::types::{ExecutionGeneration, Nonce, SessionId};
    use std::os::unix::process::CommandExt as _;
    use std::process::{Child, Command};

    const ADAPTER: AdapterInstanceId = AdapterInstanceId(1);

    struct Fixture {
        _temp: tempfile::TempDir,
        session: SessionId,
        directory: SessionDir,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let store = Store::open_at(temp.path(), &["atc", "debugger"]).unwrap();
            let session = SessionId::random().unwrap();
            Self {
                directory: SessionDir::create(&store.sessions, &session).unwrap(),
                session,
                _temp: temp,
            }
        }

        fn put<T: serde::Serialize>(&self, number: u32, kind: &str, value: &T) {
            self.directory
                .generations
                .publish(&bridge::numbered(number, kind), value)
                .unwrap();
        }

        fn request(&self, number: u32, answer: Option<ReadyAnswer>) -> Nonce {
            let nonce = Nonce::random().unwrap();
            let generation = ExecutionGeneration(number);
            self.put(
                number,
                "request",
                &GenerationRequest {
                    session: self.session.clone(),
                    adapter: ADAPTER,
                    adapter_nonce: Nonce::random().unwrap(),
                    generation,
                    nonce: nonce.clone(),
                },
            );
            if let Some(answer) = answer {
                self.put(
                    number,
                    "ready",
                    &Ready {
                        session: self.session.clone(),
                        adapter: ADAPTER,
                        generation,
                        nonce: nonce.clone(),
                        answer,
                    },
                );
            }
            nonce
        }
    }

    fn look(fixture: &Fixture) -> Remaining {
        remaining(&fixture.directory, ADAPTER, false, &[])
    }

    const GONE: ProcessId = ProcessId {
        pid: i32::MAX,
        start_seconds: 0,
        start_microseconds: 0,
    };

    fn launch() -> Option<ReadyAnswer> {
        let file = FileReference {
            path: "x".into(),
            device: 0,
            inode: 0,
        };
        let grant = Grant::Files {
            stdin: file.clone(),
            stdout: file.clone(),
            stderr: file,
            cwd: "/".into(),
        };
        Some(ReadyAnswer::Launch { grant })
    }

    fn leader() -> (Child, ProcessId) {
        let child = Command::new("/bin/sh")
            .args(["-c", "/bin/sleep 60 & exec /bin/sleep 60"])
            .process_group(0)
            .spawn()
            .unwrap();
        let process = process::identify(child.id() as i32).unwrap().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while process::descendants(process.pid).unwrap().is_empty() {
            assert!(Instant::now() < deadline, "the group has no second member");
            std::thread::sleep(POLL);
        }
        (child, process)
    }

    #[test]
    fn unanswered_refused_and_failed_generations_left_nothing() {
        let fixture = Fixture::new();
        fixture.request(1, None);
        fixture.request(
            2,
            Some(ReadyAnswer::Refused {
                message: "no".into(),
            }),
        );
        let nonce = fixture.request(3, launch());
        fixture.put(
            3,
            "failed",
            &Failed {
                nonce,
                message: "no such file".into(),
                launched: false,
                process: None,
                pid: None,
            },
        );
        // A program that was created and ended again is known by its identity.
        let nonce = fixture.request(4, launch());
        let failed = Failed {
            nonce,
            message: "the owner refused".into(),
            launched: true,
            process: Some(GONE),
            pid: Some(GONE.pid),
        };
        fixture.put(4, "failed", &failed);
        assert!(look(&fixture).is_gone());
        // Another adapter's generations are not looked at.
        fixture.request(5, launch());
        assert!(remaining(&fixture.directory, AdapterInstanceId(2), false, &[]).is_gone());
    }

    /// Sets when the answer to `number` was written.
    fn answered(fixture: &Fixture, number: u32, at: SystemTime) {
        let path = fixture
            .directory
            .generations
            .file(&bridge::numbered(number, "ready"));
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    /// The time for a launch counts from the owner's answer, and nothing lengthens it.
    #[test]
    fn the_time_for_a_launch_counts_from_the_answer() {
        const LIMIT: Duration = Duration::from_secs(60);
        let fixture = Fixture::new();
        let left = |generations: &[u32]| launch_time_left(&fixture.directory, generations, LIMIT);
        assert_eq!(left(&[1]), Duration::ZERO, "no answer");
        assert_eq!(launch_left(&fixture.directory, ADAPTER, LIMIT), None);
        fixture.request(1, launch());
        assert!(left(&[1]) > LIMIT - Duration::from_secs(5));
        answered(&fixture, 1, SystemTime::now() - Duration::from_secs(50));
        let rest = left(&[1]);
        assert!(
            rest <= Duration::from_secs(10) && rest > Duration::from_secs(5),
            "{rest:?}"
        );
        answered(&fixture, 1, SystemTime::now() - Duration::from_secs(61));
        assert_eq!(left(&[1]), Duration::ZERO, "over");
        // Still being launched, with nothing left of its time (I-1 of DBG2_1_REVIEW_R1.md).
        assert_eq!(
            launch_left(&fixture.directory, ADAPTER, LIMIT),
            Some(Duration::ZERO)
        );
        // A clock that was set back does not start the time anew.
        answered(&fixture, 1, SystemTime::now() + Duration::from_secs(3600));
        assert_eq!(left(&[1]), Duration::ZERO, "ahead");
        // The latest of several.
        fixture.request(2, launch());
        answered(&fixture, 2, SystemTime::now() - Duration::from_secs(30));
        let rest = left(&[1, 2]);
        assert!(
            rest <= Duration::from_secs(30) && rest > Duration::from_secs(25),
            "{rest:?}"
        );
        // Only generations that are being launched count.
        let about = |found: Duration| rest.abs_diff(found) < Duration::from_secs(1);
        assert!(about(
            launch_left(&fixture.directory, ADAPTER, LIMIT).unwrap()
        ));
        let nonce = fixture.request(3, launch());
        fixture.put(
            3,
            "launched",
            &Launched {
                nonce,
                process: GONE,
            },
        );
        assert_eq!(left(&[]), Duration::ZERO);
        assert!(about(
            launch_left(&fixture.directory, ADAPTER, LIMIT).unwrap()
        ));
    }

    #[test]
    fn an_answered_generation_without_an_outcome_is_not_confirmed() {
        let fixture = Fixture::new();
        fixture.request(1, launch());
        let found = look(&fixture);
        assert_eq!(found.in_flight, [1]);
        assert!(!found.is_gone());
        // A record of an earlier request does not settle this one.
        fixture.put(
            1,
            "failed",
            &Failed {
                nonce: Nonce::random().unwrap(),
                message: String::new(),
                launched: false,
                process: None,
                pid: None,
            },
        );
        assert_eq!(look(&fixture).in_flight, [1]);
    }

    #[test]
    fn a_program_is_gone_only_when_its_whole_group_is() {
        let fixture = Fixture::new();
        let (mut child, process) = leader();
        let nonce = fixture.request(1, launch());
        fixture.put(1, "launched", &Launched { nonce, process });
        assert_eq!(look(&fixture).programs, [process]);

        // The program ends but its child stays in the group.
        child.kill().unwrap();
        child.wait().unwrap();
        let found = look(&fixture);
        assert!(found.programs.is_empty() && found.others.is_empty());
        let [orphan] = found.orphans[..] else {
            panic!("the child is not in the group: {found:?}");
        };
        assert_ne!(orphan.pid, process.pid);
        assert!(process::is_running(orphan));
        assert!(!found.is_gone() && found.runs() && !found.is_settled());
        let told = found.describe();
        assert!(told.contains(&orphan.pid.to_string()), "{told}");
        // It can still be looked up by its own identity later, and is counted once.
        assert_eq!(found.left().running, [orphan]);
        let again = remaining(&fixture.directory, ADAPTER, false, &[orphan]);
        assert_eq!(
            (&again.orphans[..], &again.others[..]),
            (&[orphan][..], &[][..])
        );

        // SAFETY: the group was created by this test and still has a member.
        unsafe { libc::kill(-process.pid, libc::SIGKILL) };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !look(&fixture).is_gone() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(POLL);
        }
    }

    /// The program was ended before the hook could look up its identity.
    #[test]
    fn a_number_without_an_identity_proves_only_that_nothing_has_it() {
        let failed = |nonce, pid| Failed {
            nonce,
            message: "the new process cannot be identified".into(),
            launched: true,
            process: None,
            pid,
        };
        let fixture = Fixture::new();
        let nonce = fixture.request(1, launch());
        fixture.put(1, "failed", &failed(nonce, Some(GONE.pid)));
        assert!(look(&fixture).is_gone());

        // Something has the number. It may be the program or not, and it is left alone.
        let (mut child, process) = leader();
        let nonce = fixture.request(2, launch());
        fixture.put(2, "failed", &failed(nonce, Some(process.pid)));
        let found = look(&fixture);
        assert!(!found.is_gone() && !found.runs());
        assert!(found.describe().contains("not known whether"));
        assert!(found.left().running.is_empty());
        assert!(child.try_wait().unwrap().is_none());
        process::kill_group_of(process);
        child.wait().unwrap();
        wait_for(&fixture, Remaining::is_gone);

        // Without even a number, nothing can be looked up.
        let nonce = fixture.request(3, launch());
        fixture.put(3, "failed", &failed(nonce, None));
        assert_eq!(look(&fixture).in_flight, [3]);
    }

    fn wait_for(fixture: &Fixture, reached: impl Fn(&Remaining) -> bool) -> Remaining {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let found = look(fixture);
            if reached(&found) {
                return found;
            }
            assert!(Instant::now() < deadline, "{found:?}");
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn an_ended_program_in_the_process_table_is_neither_running_nor_unnoticed() {
        let fixture = Fixture::new();
        let (mut child, process) = leader();
        let nonce = fixture.request(1, launch());
        fixture.put(1, "launched", &Launched { nonce, process });
        // The whole group ends, but this process does not wait for the program yet.
        process::kill_group_of(process);
        let found = wait_for(&fixture, Remaining::is_gone);
        assert_eq!(found.zombies(), [process]);
        assert_eq!(found.left().zombies, [process]);
        assert!(found.left().reclaimed);
        // Waiting gives it a moment to disappear, and then goes on without that.
        let found = wait(Duration::from_secs(10), || look(&fixture), |_, _| {});
        assert_eq!(found.zombies(), [process]);
        child.wait().unwrap();
        assert!(look(&fixture).zombies().is_empty());
    }

    #[test]
    fn a_process_that_cannot_be_looked_up_is_not_gone() {
        let fixture = Fixture::new();
        let nonce = fixture.request(1, launch());
        // Process 1 belongs to another user.
        let process = ProcessId { pid: 1, ..GONE };
        fixture.put(1, "launched", &Launched { nonce, process });
        let found = look(&fixture);
        assert!(!found.is_gone() && !found.runs());
        assert!(found.describe().contains("cannot be looked up"));
        assert!(!found.left().reclaimed);
    }

    /// The same for every other record: the debug server, the adapter, and what its host saw.
    #[test]
    fn a_failed_lookup_of_any_recorded_process_is_not_an_absence() {
        // Process 1 belongs to another user.
        let process = ProcessId { pid: 1, ..GONE };
        let is_open = |found: Remaining| {
            assert!(!found.is_gone() && !found.runs() && !found.is_settled());
            assert!(found.describe().contains("cannot be looked up"));
            assert!(!found.left().reclaimed);
        };

        let fixture = Fixture::new();
        is_open(remaining(&fixture.directory, ADAPTER, false, &[process]));

        let nonce = fixture.request(1, launch());
        let launched = Launched {
            nonce: nonce.clone(),
            process: GONE,
        };
        fixture.put(1, "launched", &launched);
        assert!(look(&fixture).is_gone());
        let guard = GuardRecord {
            nonce,
            debug_server: process,
        };
        fixture.put(1, "guard", &guard);
        is_open(look(&fixture));

        let fixture = Fixture::new();
        fixture
            .directory
            .adapters
            .publish("1.process.json", &AdapterProcess { process })
            .unwrap();
        is_open(remaining(&fixture.directory, ADAPTER, true, &[]));
    }

    #[test]
    fn a_number_that_belongs_to_a_later_process_shows_that_the_group_is_gone() {
        let fixture = Fixture::new();
        let (mut child, process) = leader();
        let nonce = fixture.request(1, launch());
        let earlier = ProcessId {
            start_seconds: process.start_seconds - 10,
            ..process
        };
        fixture.put(
            1,
            "launched",
            &Launched {
                nonce,
                process: earlier,
            },
        );
        assert!(look(&fixture).is_gone());
        process::kill_group_of(process);
        child.wait().unwrap();
    }

    #[test]
    fn an_adapter_without_a_record_is_not_confirmed() {
        let fixture = Fixture::new();
        let with_adapter = || remaining(&fixture.directory, ADAPTER, true, &[]);
        assert!(!with_adapter().is_gone());
        let (mut child, process) = leader();
        fixture
            .directory
            .adapters
            .publish("1.process.json", &AdapterProcess { process })
            .unwrap();
        assert!(with_adapter().runs());
        // A process that only the host saw counts as well, and once.
        assert_eq!(
            remaining(&fixture.directory, ADAPTER, false, &[process]).others,
            [process]
        );
        assert_eq!(
            remaining(&fixture.directory, ADAPTER, true, &[process]).others,
            [process]
        );
        process::kill_group_of(process);
        child.wait().unwrap();
        assert!(with_adapter().is_gone());
    }
}
