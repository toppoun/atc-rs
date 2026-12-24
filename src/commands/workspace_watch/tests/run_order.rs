//! The order of runs in the Cross-Contest Watch, with a worker that runs no program.

use super::*;
use crate::commands::controlled_runs::{ControlledRun, ControlledRuns, Operation};
use crate::tui::message::{RunHoldGuard, RunRequest};

fn controlled_index(root: &Path, gate: &Arc<CheckGate>) -> (WatchIndex, ControlledRuns) {
    let runs = ControlledRuns::start();
    let mut index = stepped_index_with(root, runs.worker());
    index.file_watcher.isolate_callbacks_for_test();
    index.verification_hook = Some(gate.hook());
    (index, runs)
}

/// One notification batch for a save of `path` that was first noticed at `detected_at`.
fn notify_at(index: &mut WatchIndex, path: &Path, detected_at: Instant) {
    let path = observed(path);
    let epoch = index.sources[&path].epoch;
    index
        .process(WorkspaceBatch {
            paths: vec![watcher::NotifiedPath {
                path,
                epoch,
                detected_at,
            }],
            reconcile: false,
            rescan: false,
            synthetic: true,
            recover: false,
            error: None,
            peak_paths: 0,
        })
        .unwrap();
}

fn unconsumed_since(index: &WatchIndex, path: &Path) -> Option<Instant> {
    index.sources[&observed(path)].unconsumed_since
}

#[test]
fn a_save_keeps_its_detection_time_while_it_waits_for_the_sample_check() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    fixture(root, "abc480", true);
    let gate = Arc::new(CheckGate::default());
    let (mut index, runs) = controlled_index(root, &gate);
    let source = root.join("abc480/A.py");
    gate.hold("abc480");
    let waited = Instant::now();
    fs::write(&source, "print(1)\n").unwrap();
    notify_at(&mut index, &source, waited);
    assert_eq!(waiting(&index), 1);
    runs.assert_none_started();
    gate.release("abc480");
    index.settle_admissions();
    let run = runs.next();
    assert_eq!(run.request.issued_at, waited);
    runs.settle();
    assert!(!run.is_cancelled());
    run.finish();

    // The check has passed: the next save is admitted at once, also with its detection time.
    let direct = Instant::now();
    fs::write(&source, "print(22)\n").unwrap();
    notify_at(&mut index, &source, direct);
    assert_eq!(runs.next().request.issued_at, direct);
}

#[test]
fn a_save_refused_at_capacity_is_recovered_with_its_detection_time_only_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    fixture(root, "abc480", true);
    fixture(root, "abc481", true);
    let gate = Arc::new(CheckGate::default());
    let (mut index, runs) = controlled_index(root, &gate);
    index.admission_limit = 1;
    let first = root.join("abc480/A.py");
    let refused = root.join("abc481/A.py");
    gate.hold("abc480");
    fs::write(&first, "print(1)\n").unwrap();
    notify_unsettled(&mut index, &first);
    let detected_at = Instant::now();
    fs::write(&refused, "print(1)\n").unwrap();
    notify_at(&mut index, &refused, detected_at);
    assert_eq!(unconsumed_since(&index, &refused), Some(detected_at));
    gate.release("abc480");
    index.settle_admissions();
    runs.next().finish();
    periodic_pass(&mut index);
    let recovered = runs.next();
    assert_eq!(recovered.request.issued_at, detected_at);
    recovered.finish();
    assert_eq!(unconsumed_since(&index, &refused), None);

    // Without a notification, a later save counts from the pass that finds it.
    let before = Instant::now();
    fs::write(&refused, "print(22)\n").unwrap();
    periodic_pass(&mut index);
    assert!(runs.next().request.issued_at >= before);
}

/// Windows: another program that shares no access makes the source unreadable for a moment.
#[cfg(windows)]
#[test]
fn an_unreadable_save_keeps_its_detection_time_until_a_newer_notification() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    fixture(root, "abc480", true);
    let gate = Arc::new(CheckGate::default());
    let (mut index, runs) = controlled_index(root, &gate);
    let source = root.join("abc480/A.py");
    let unreadable = |index: &mut WatchIndex, content: &str| {
        fs::write(&source, content).unwrap();
        let held = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&source)
            .unwrap();
        let detected_at = Instant::now();
        notify_at(index, &source, detected_at);
        drop(held);
        assert_eq!(accepted(index), 0);
        assert_eq!(unconsumed_since(index, &source), Some(detected_at));
        detected_at
    };
    unreadable(&mut index, "print(1)\n");
    let detected_at = unreadable(&mut index, "print(22)\n");
    periodic_pass(&mut index);
    let recovered = runs.next();
    assert_eq!(recovered.request.issued_at, detected_at);
    recovered.finish();
    assert_eq!(unconsumed_since(&index, &source), None);
}

/// The file is readable, but the Workspace that owns the contest cannot be confirmed.
#[test]
fn a_save_whose_route_does_not_check_out_is_recovered_with_its_detection_time() {
    for operation in Operation::ALL {
        for notified_again in [false, true] {
            let mut watch = Watch::new();
            // The passes below also read E, and a missing source would end its operation.
            watch.save(E);
            watch.run_test(E);
            let hold = watch.hold();
            let source = watch.path(D);
            let epoch = watch.index.sources[&observed(&source)].epoch;
            let manifest = watch.temp.path().join(".atc-workspace.toml");
            let moved = watch.temp.path().join("moved.toml");
            let first = Instant::now();
            fs::rename(&manifest, &moved).unwrap();
            watch.save_detected(D, first);
            fs::rename(&moved, &manifest).unwrap();
            assert_eq!(accepted(&watch.index), 1, "only the save of E");
            assert_eq!(waiting(&watch.index), 0);
            assert_eq!(unconsumed_since(&watch.index, &source), Some(first));
            // What the next turn does after the failure. The contest stays the same one.
            assert!(watch.index.topology_dirty);
            watch.index.reconcile(None).unwrap();
            assert_eq!(watch.index.sources[&observed(&source)].epoch, epoch);
            assert_eq!(unconsumed_since(&watch.index, &source), Some(first));

            let run = watch.operate(operation, E);
            let detected_at = if notified_again {
                // A newer save counts from its own notification, so it is the later one.
                let newer = Instant::now();
                watch.save_detected(D, newer);
                watch.index.settle_admissions();
                newer
            } else {
                periodic_pass(&mut watch.index);
                first
            };
            watch.runs.settle();
            assert_eq!(accepted(&watch.index), 2);
            assert_eq!(unconsumed_since(&watch.index, &source), None);
            assert_eq!(run.is_cancelled(), notified_again);
            if !notified_again {
                run.finish();
            }
            watch.runs.assert_none_started();
            hold.release();
            assert_eq!(watch.run_test(D).issued_at, detected_at);
            // Recovered only once.
            periodic_pass(&mut watch.index);
            watch.runs.assert_none_started();
        }
    }
}

#[test]
fn a_notification_does_not_use_the_time_of_an_older_unconsumed_save() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    let contest = fixture(root, "abc480", true);
    let gate = Arc::new(CheckGate::default());
    let (mut index, runs) = controlled_index(root, &gate);
    let source = root.join("abc480/A.py");
    let key = observed(&source);
    let old = Instant::now();
    index.sources.get_mut(&key).unwrap().unconsumed_since = Some(old);
    let detected_at = Instant::now() + Duration::from_millis(1);
    fs::write(&source, "print(1)\n").unwrap();
    notify_at(&mut index, &source, detected_at);
    index.settle_admissions();
    let run = runs.next();
    assert_eq!(run.request.issued_at, detected_at);
    run.finish();

    // A removal, a pass that finds no change and Home each end the older save.
    let entry = |index: &mut WatchIndex| {
        index.sources.get_mut(&key).unwrap().unconsumed_since = Some(old);
    };
    entry(&mut index);
    periodic_pass(&mut index);
    assert_eq!(unconsumed_since(&index, &source), None);
    entry(&mut index);
    fs::remove_file(&source).unwrap();
    notify_unsettled(&mut index, &source);
    assert_eq!(unconsumed_since(&index, &source), None);
    suspend(&mut index);
    entry(&mut index);
    fs::write(&source, "print(3)\n").unwrap();
    notify_unsettled(&mut index, &source);
    assert_eq!(unconsumed_since(&index, &source), None);
    reopen(&mut index, root, &contest);
}

/// Two registered contests. `D` is the source whose normal tests are held.
struct Watch {
    // Dropped before the worker, which it uses.
    index: WatchIndex,
    runs: ControlledRuns,
    gate: Arc<CheckGate>,
    contests: [Contest; 2],
    saves: usize,
    temp: tempfile::TempDir,
}

const D: &str = "abc480";
const E: &str = "abc481";

impl Watch {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        config(temp.path(), "");
        let contests = [D, E].map(|id| fixture(temp.path(), id, true));
        let gate = Arc::new(CheckGate::default());
        let (index, runs) = controlled_index(temp.path(), &gate);
        Self {
            index,
            runs,
            gate,
            contests,
            saves: 0,
            temp,
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.temp.path().join(id).join("A.py")
    }

    fn source() -> SourceName {
        SourceName::primary_fixture("A", Language::Python)
    }

    /// Opens the view of a contest, as a contest switch does.
    fn open(&mut self, id: &str) -> RunGeneration {
        let contest = self
            .contests
            .iter()
            .find(|contest| contest.contest_id == id)
            .unwrap();
        let attached = reopen(&mut self.index, self.temp.path(), contest);
        attached.registration.0
    }

    /// Without opening the contest, which would check its samples.
    fn hold(&self) -> RunHoldGuard {
        let generation = &self.index.contests[D].context.generation;
        generation
            .hold_samples(&generation.scope().target("abc480_a"), &Self::source())
            .expect("a hold is in progress")
    }

    /// The first notification of a save, handled now.
    fn save_detected(&mut self, id: &str, detected_at: Instant) {
        let path = self.path(id);
        self.saves += 1;
        fs::write(&path, format!("print({})\n", "1".repeat(self.saves))).unwrap();
        notify_at(&mut self.index, &path, detected_at);
    }

    /// A save whose notification is handled now. It may still wait for the sample check.
    fn notice(&mut self, id: &str) {
        self.save_detected(id, Instant::now());
    }

    fn save(&mut self, id: &str) {
        self.notice(id);
        self.index.settle_admissions();
        self.runs.settle();
    }

    fn send(&self, request: &RunRequest) {
        self.runs
            .sender()
            .send(RunWorkerCommand::Run(request.clone()))
            .unwrap();
        self.runs.settle();
    }

    fn operate(&mut self, operation: Operation, id: &str) -> ControlledRun {
        let generation = self.open(id);
        let task = format!("{id}_a");
        let revision = generation.source_gate(&task).select_source(&Self::source());
        let request = operation.issue(&generation, &task, &Self::source(), revision);
        self.send(&request);
        let run = self.runs.next();
        assert_eq!(run.request, request);
        run
    }

    /// The next attempt is a normal test of the contest. Ends it.
    #[track_caller]
    fn run_test(&self, id: &str) -> RunRequest {
        let run = self.runs.next();
        assert_eq!(run.request.target.scope.contest_id(), id);
        assert_eq!(run.request.kind, RunKind::Samples);
        assert!(!run.is_cancelled());
        run.finish();
        run.request.clone()
    }
}

#[test]
fn a_save_cancels_an_operation_in_any_contest_and_then_runs_once() {
    for operation in Operation::ALL {
        for on in [D, E] {
            let mut watch = Watch::new();
            let run = watch.operate(operation, on);
            watch.save(D);
            assert!(run.is_cancelled(), "{operation:?} in {on}");
            watch.run_test(D);
            watch.runs.assert_none_started();
        }
    }
}

#[test]
fn a_save_that_waits_for_the_sample_check_cancels_an_operation_started_meanwhile() {
    for operation in Operation::ALL {
        let mut watch = Watch::new();
        watch.gate.hold(D);
        watch.notice(D);
        assert_eq!(waiting(&watch.index), 1);
        let run = watch.operate(operation, E);
        watch.runs.assert_none_started();
        assert!(!run.is_cancelled());
        watch.gate.release(D);
        watch.index.settle_admissions();
        watch.runs.settle();
        assert_eq!(accepted(&watch.index), 1);
        assert!(run.is_cancelled());
        watch.run_test(D);
        watch.runs.assert_none_started();
    }
}

#[test]
fn an_operation_interrupts_a_test_and_only_that_of_another_problem_runs_again() {
    for operation in Operation::ALL {
        for on in [D, E] {
            let mut watch = Watch::new();
            watch.save(D);
            let test = watch.runs.next();
            let run = watch.operate(operation, on);
            assert!(test.is_cancelled());
            watch.runs.assert_none_started();
            assert!(!run.is_cancelled());
            run.finish();
            if on == E {
                assert_eq!(watch.run_test(D), test.request);
            }
            watch.runs.assert_none_started();
        }
    }
}

/// Windows: another program that shares no access makes the source unreadable for a moment.
#[cfg(windows)]
#[test]
fn unreadable_saves_run_once_when_a_later_pass_reads_the_last_one() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let mut watch = Watch::new();
    let source = watch.path(D);
    for content in ["print(1)\n", "print(22)\n"] {
        fs::write(&source, content).unwrap();
        let unshared = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&source)
            .unwrap();
        notify_unsettled(&mut watch.index, &source);
        drop(unshared);
        assert_eq!(accepted(&watch.index), 0);
        assert_eq!(waiting(&watch.index), 0);
    }
    watch.runs.assert_none_started();
    periodic_pass(&mut watch.index);
    watch.run_test(D);
    // Recovered only once.
    periodic_pass(&mut watch.index);
    assert_eq!(accepted(&watch.index), 1);
    watch.runs.assert_none_started();
}

/// The file is readable, but the Workspace that owns the contest cannot be confirmed.
#[test]
fn a_save_whose_route_does_not_check_out_runs_once_when_it_does() {
    for notified_again in [false, true] {
        let mut watch = Watch::new();
        let source = observed(&watch.path(D));
        let epoch = watch.index.sources[&source].epoch;
        let manifest = watch.temp.path().join(".atc-workspace.toml");
        let moved = watch.temp.path().join("moved.toml");
        fs::rename(&manifest, &moved).unwrap();
        watch.notice(D);
        fs::rename(&moved, &manifest).unwrap();
        assert_eq!(accepted(&watch.index), 0);
        assert_eq!(waiting(&watch.index), 0);
        // What the next turn does after the failure. The contest stays the same one.
        assert!(watch.index.topology_dirty);
        watch.index.reconcile(None).unwrap();
        assert_eq!(watch.index.sources[&source].epoch, epoch);
        watch.runs.assert_none_started();

        if notified_again {
            watch.save(D);
        } else {
            periodic_pass(&mut watch.index);
        }
        watch.run_test(D);
        // Recovered only once.
        periodic_pass(&mut watch.index);
        assert_eq!(accepted(&watch.index), 1);
        watch.runs.assert_none_started();
    }
}

#[test]
fn held_saves_run_once_after_the_operation_that_started_meanwhile() {
    for operation in Operation::ALL {
        let mut watch = Watch::new();
        // Detected before the hold, and handled in it.
        let detected_at = Instant::now();
        let hold = watch.hold();
        watch.save_detected(D, detected_at);
        watch.index.settle_admissions();
        watch.runs.assert_none_started();
        watch.save(D);
        let latest = Instant::now();
        watch.save_detected(D, latest);
        watch.runs.assert_none_started();
        let run = watch.operate(operation, E);
        hold.release();
        watch.runs.assert_none_started();
        assert!(!run.is_cancelled());
        run.finish();
        assert_eq!(watch.run_test(D).issued_at, latest);
        watch.runs.assert_none_started();
    }
}

#[test]
fn a_save_that_waits_for_the_sample_check_does_not_cancel_a_later_operation() {
    for operation in Operation::ALL {
        for released_first in [false, true] {
            let mut watch = Watch::new();
            let mut hold = Some(watch.hold());
            watch.gate.hold(D);
            watch.save_detected(D, Instant::now());
            assert_eq!(waiting(&watch.index), 1);
            let run = watch.operate(operation, E);
            if released_first {
                hold.take().unwrap().release();
            }
            watch.gate.release(D);
            watch.index.settle_admissions();
            watch.runs.settle();
            assert_eq!(accepted(&watch.index), 1);
            assert!(!run.is_cancelled());
            run.finish();
            if let Some(hold) = hold {
                watch.runs.assert_none_started();
                hold.release();
            }
            watch.run_test(D);
            watch.runs.assert_none_started();
        }
    }
}

#[test]
fn a_save_admitted_in_the_next_hold_waits_for_it() {
    let mut watch = Watch::new();
    let first = watch.hold();
    watch.gate.hold(D);
    watch.save_detected(D, Instant::now());
    first.release();
    let second = watch.hold();
    watch.gate.release(D);
    watch.index.settle_admissions();
    assert_eq!(accepted(&watch.index), 1);
    watch.runs.assert_none_started();
    second.release();
    watch.run_test(D);
    watch.runs.assert_none_started();
}

#[test]
fn an_operation_is_cancelled_by_a_later_save_of_the_held_source() {
    for operation in Operation::ALL {
        let mut watch = Watch::new();
        let hold = watch.hold();
        watch.save(D);
        let run = watch.operate(operation, E);
        watch.save(D);
        assert!(run.is_cancelled());
        watch.runs.assert_none_started();
        hold.release();
        watch.run_test(D);

        // One on the held problem itself starts at once, and is cancelled by any save.
        let hold = watch.hold();
        let detected_at = Instant::now();
        let run = watch.operate(operation, D);
        watch.save_detected(D, detected_at);
        watch.runs.settle();
        assert!(run.is_cancelled());
        watch.runs.assert_none_started();
        hold.release();
        watch.run_test(D);
        watch.runs.assert_none_started();
    }
}

#[test]
fn a_hold_lasts_through_contest_switches_and_lets_the_other_contest_run() {
    let mut watch = Watch::new();
    let hold = watch.hold();
    let generation = watch.open(D);
    watch.save(D);
    let other = watch.open(E);
    watch.save(E);
    watch.run_test(E);
    let rerun = other.request("abc481_a", Watch::source(), false, RunKind::Samples);
    watch.send(&rerun);
    assert_eq!(watch.run_test(E), rerun);
    watch.runs.assert_none_started();

    // Back in the first contest: the same generation, still held.
    let returned = watch.open(D);
    assert_eq!(returned.scope(), generation.scope());
    let target = returned.scope().target("abc480_a");
    assert!(returned.hold_samples(&target, &Watch::source()).is_none());
    let rerun = returned.request("abc480_a", Watch::source(), false, RunKind::Samples);
    watch.send(&rerun);
    watch.runs.assert_none_started();
    hold.release();
    assert_eq!(watch.run_test(D), rerun);
    watch.runs.assert_none_started();
}

#[test]
fn a_removed_source_and_an_ended_session_start_nothing_after_the_hold() {
    let mut watch = Watch::new();
    let hold = watch.hold();
    let path = watch.path(D);
    watch.save(D);
    fs::remove_file(&path).unwrap();
    notify(&mut watch.index, &path);
    watch.runs.assert_none_started();
    // Created again under the same name: only the new save waits.
    watch.save(D);
    watch.runs.assert_none_started();
    hold.release();
    watch.run_test(D);
    watch.runs.assert_none_started();

    for released in [true, false] {
        let hold = watch.hold();
        watch.save(D);
        suspend(&mut watch.index);
        if released {
            hold.release();
        } else {
            drop(hold);
        }
        watch.runs.assert_none_started();
        // The next execution session has a new generation without the hold.
        watch.open(D);
        watch.save(D);
        watch.run_test(D);
        watch.runs.assert_none_started();
    }
}
