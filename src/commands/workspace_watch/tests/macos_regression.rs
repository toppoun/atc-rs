use super::*;

fn drain_native_startup(index: &mut WatchIndex, root: &Path) {
    fs::write(root.join(watcher::PROBE_NAME_FOR_TEST), "probe").unwrap();
    index.file_watcher.wait_probe_for_test();
    if let Some(batch) = index.file_watcher.take_received() {
        index.process(batch).unwrap();
    }
    periodic_pass(index);
}

fn deliver_native_source(index: &mut WatchIndex, path: &Path) {
    let path = observed(path);
    let epoch = index.sources[&path].epoch;
    wait_for(|| {
        index
            .file_watcher
            .has_pending_source(&path, epoch)
            .then_some(())
    });
    let batch = wait_for(|| index.file_watcher.take_ready());
    let expected = (path, epoch);
    assert!(batch.paths.iter().any(|changed| *changed == expected));
    index.process(batch).unwrap();
    index.settle_admissions();
}

#[test]
fn r3_open_registers_the_partly_baselined_contest_before_background_finishes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    let large = large_fixture(root, "abc900", 90);
    large_fixture(root, "abc901", 150);
    fixture(root, "abc902", false);
    let target = root.join("abc900");
    let source = target.join("001.py");
    let mut index = initialized_index(root);
    drain_native_startup(&mut index, root);
    index.index_pending("abc900");
    index.index_pending("abc901");
    let path = index.unstamped.pop_front().unwrap();
    index.take_baseline(&path);
    let directory = observed(&source).parent().unwrap().to_owned();
    assert!(
        index
            .installed
            .contains_key(&watcher::watch_directory(root).unwrap())
    );
    assert!(!index.installed.contains_key(&directory));

    index.attach(&target, &large).unwrap();
    fs::write(&source, "print(8)\n").unwrap();
    let epoch = index.contests["abc900"].epoch;
    assert_eq!(index.installed[&directory].epoch, Some(epoch));
    assert!(baselined(&index, "abc900"));
    assert_eq!(index.unstamped.len(), 300);
    assert_eq!(progress(&index), Some((1, 3)));

    // The callback comes from the kernel, with the current logical watch's user_data.
    // Process that batch before a fingerprint pass can make it a recovery instead.
    deliver_native_source(&mut index, &source);
    assert_eq!(latest(&index).origin, SaveOrigin::Notification);
    assert_eq!(latest(&index).target.scope.contest_id(), "abc900");
    periodic_pass(&mut index);
    assert_eq!(accepted(&index), 1);
    index.reconcile(None).unwrap();
    assert_eq!(
        index.unstamped.len(),
        300,
        "topology reconciliation does not read baselines"
    );
    index.advance_initialization().unwrap();
    assert!((276..300).contains(&index.unstamped.len()));
    index.complete_initialization();
    assert_eq!(progress(&index), None);
    assert_eq!(index.installed.len(), 4);
}

#[test]
fn r3_failed_registrations_wait_independently_and_keep_healthy_notifications() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    let healthy = fixture(root, "abc480", false);
    let temporary = fixture(root, "abc481", false);
    fixture(root, "abc482", false);
    let healthy_path = root.join("abc480/A.py");
    fs::write(&healthy_path, "print(0)\n").unwrap();
    let temporary_dir = watcher::watch_directory(&root.join("abc481")).unwrap();
    let permanent_dir = watcher::watch_directory(&root.join("abc482")).unwrap();
    let mut index = initialized_index(root);
    drain_native_startup(&mut index, root);
    index.attach(&root.join("abc480"), &healthy).unwrap();
    index
        .file_watcher
        .refused_fsevents_paths
        .extend([temporary_dir.clone(), permanent_dir.clone()]);
    index.index_pending("abc482");
    index.take_baselines_of(index.contests["abc482"].epoch);
    assert_eq!(progress(&index), Some((1, 3)));
    // Opening the last pending Contest can finish the initial batch even when its own
    // logical registration fails. The warning must replace the initialization display.
    let outcome = index.attach(&root.join("abc481"), &temporary);
    assert!(matches!(outcome, Err(error) if error.kind() == io::ErrorKind::WouldBlock));

    assert_eq!(index.installed.len(), 2);
    assert_eq!(progress(&index), None);
    assert!(warning(&index).contains("2 FSEvents registrations pending retry"));
    assert!(!index.macos_registrations.retry_due(Instant::now()));
    assert!(
        index
            .macos_registrations
            .retry_due(Instant::now() + Duration::from_secs(2))
    );
    let batches = index.file_watcher.applied_batches;
    for _ in 0..32 {
        step(&mut index, None);
    }
    assert_eq!(index.file_watcher.applied_batches, batches);
    assert!(!index.topology_dirty);

    fs::write(&healthy_path, "print(1)\n").unwrap();
    deliver_native_source(&mut index, &healthy_path);
    assert_eq!(latest(&index).origin, SaveOrigin::Notification);
    suspend(&mut index);
    let outcome = index.attach(&root.join("abc481"), &temporary);
    assert!(matches!(outcome, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    assert!(index.suspended);
    assert_eq!(index.file_watcher.applied_batches, batches);

    let old_epoch = index.contests["abc482"].epoch;
    index
        .file_watcher
        .refused_fsevents_paths
        .remove(&temporary_dir);
    index.macos_registrations.make_retries_due_for_test();
    for _ in 0..2 {
        step(&mut index, None);
    }
    assert!(index.installed.contains_key(&temporary_dir));
    assert!(!index.installed.contains_key(&permanent_dir));
    assert!(warning(&index).contains("1 FSEvents registrations pending retry"));
    assert_eq!(
        reopen(&mut index, root, &temporary).resumed_through,
        Some(1)
    );

    fs::rename(root.join("abc482"), root.join("previous")).unwrap();
    let replacement = fixture(root, "abc482", false);
    index
        .file_watcher
        .refused_fsevents_paths
        .remove(&permanent_dir);
    index.reconcile(None).unwrap();
    index.attach(&root.join("abc482"), &replacement).unwrap();
    assert_ne!(index.installed[&permanent_dir].epoch, Some(old_epoch));
    assert!(index.macos_registrations.warning().is_none());
}

#[test]
fn r3_mac_slot_stays_reserved_after_verifier_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    config(root, "");
    fixture(root, "abc480", true);
    let source = root.join("abc480/A.py");
    let slot = WorkspaceWatchSlot::default();
    let worker = Arc::new(RunWorker::start_workspace().unwrap());
    let (entered, checking) = mpsc::channel();
    let (release, blocked) = mpsc::channel::<()>();
    let watch = WorkspaceWatcher::start_with(
        root,
        RunnerConfig::default(),
        worker.clone(),
        slot.reserve().unwrap(),
        move |index| {
            index.verifier_stop_limit = Duration::from_millis(25);
            let blocked = Mutex::new(blocked);
            index.verification_hook = Some(Arc::new(move |_, _| {
                entered.send(()).unwrap();
                let _ = blocked.lock().unwrap().recv_timeout(Duration::from_secs(8));
                Ok(())
            }));
        },
    )
    .unwrap();
    watch.wait_initialized_for_test().unwrap();
    watch.isolate_from_backend().unwrap();
    fs::write(&source, "print(1)\n").unwrap();
    watch.notify_unsettled_for_test(&source).unwrap();
    checking.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        slot.reserve().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(watch.stop().unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        slot.reserve().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    release.send(()).unwrap();
    let lifetime = wait_for(|| slot.reserve().ok());
    let watch = WorkspaceWatcher::start_with(
        root,
        RunnerConfig::default(),
        worker.clone(),
        lifetime,
        |_| {},
    )
    .unwrap();
    watch.settle_native_for_test(root).unwrap();
    stop(worker, watch);
    assert!(slot.reserve().is_ok());
}
