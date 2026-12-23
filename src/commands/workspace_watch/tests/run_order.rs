//! The order of runs in the Cross-Contest Watch, with a worker that runs no program.

use super::*;
use crate::commands::controlled_runs::ControlledRuns;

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
