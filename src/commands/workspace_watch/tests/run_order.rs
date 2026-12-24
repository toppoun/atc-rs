//! The order of runs in the Cross-Contest Watch, with a worker that runs no program.

use super::*;
use crate::commands::controlled_runs::{ControlledRun, ControlledRuns, Operation};
use crate::tui::message::RunRequest;

/// Two registered contests without a source.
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
        let runs = ControlledRuns::start();
        let mut index = stepped_index_with(temp.path(), runs.worker());
        index.file_watcher.isolate_callbacks_for_test();
        index.verification_hook = Some(gate.hook());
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

    /// A save whose notification is handled now. It may still wait for the sample check.
    fn notice(&mut self, id: &str) {
        let path = self.path(id);
        self.saves += 1;
        fs::write(&path, format!("print({})\n", "1".repeat(self.saves))).unwrap();
        notify_unsettled(&mut self.index, &path);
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

#[test]
fn a_save_refused_at_capacity_runs_once_when_a_later_pass_recovers_it() {
    let mut watch = Watch::new();
    watch.index.admission_limit = 1;
    watch.gate.hold(D);
    watch.notice(D);
    watch.notice(E);
    assert_eq!(waiting(&watch.index), 1);
    watch.gate.release(D);
    watch.index.settle_admissions();
    watch.run_test(D);
    watch.runs.assert_none_started();
    periodic_pass(&mut watch.index);
    watch.run_test(E);
    // Recovered only once.
    periodic_pass(&mut watch.index);
    watch.runs.assert_none_started();

    // A pass also finds a later save without a notification.
    fs::write(watch.path(E), "print('found')\n").unwrap();
    periodic_pass(&mut watch.index);
    watch.run_test(E);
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
