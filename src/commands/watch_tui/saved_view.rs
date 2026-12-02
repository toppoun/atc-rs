use super::{
    ContestSession, FinalizedContestEntry, SilentContestReporter, finalize_prepared_contest_entry,
    prepare_workspace_contest_entry,
};
use crate::app_context::AppContext;
use crate::commands::workspace_watch::{SaveOrigin, SaveReceipt, SaveReceipts};
use crate::tui::{
    ContestSwitchMutation, ContestSwitchRequest, SavedSource, SavedViewEvent, SavedViewUpdate,
    message::{RunScope, RunWorkerCommand},
};
use crate::workspace;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc::Sender};
use std::thread::{self, JoinHandle};

pub(super) struct SavedViewSwitch {
    receipts: SaveReceipts,
    root: PathBuf,
    handled_through: u64,
    job: Option<Preparation>,
    failure: Option<Arc<str>>,
    next: Option<(ContestSession, SavedSource)>,
}

struct Preparation {
    save: SaveReceipt,
    handle: JoinHandle<io::Result<Option<FinalizedContestEntry>>>,
}

impl SavedViewSwitch {
    /// Saves accepted through `handled_through` are never offered: a reopened Workspace
    /// view starts after the saves of the execution session that Home ended.
    pub(super) fn new(root: PathBuf, receipts: SaveReceipts, handled_through: u64) -> Self {
        Self {
            receipts,
            root,
            handled_through,
            job: None,
            failure: None,
            next: None,
        }
    }

    pub(super) fn take_next(&mut self) -> Option<(ContestSession, SavedSource)> {
        self.next.take()
    }

    pub(super) fn update(
        &mut self,
        event: SavedViewEvent,
        visible: &RunScope,
        run_tx: &Sender<RunWorkerCommand>,
    ) -> SavedViewUpdate {
        let blocked = match event {
            SavedViewEvent::Poll { blocked } => blocked,
            SavedViewEvent::ManualCommit => {
                // This is the same lock boundary at which the watcher enqueues and numbers saves.
                self.handled_through = self.receipts.accepted_sequence();
                self.failure = None;
                return SavedViewUpdate::Status(None);
            }
        };
        let (latest, collecting) = self.receipts.latest_after(self.handled_through);
        if blocked && (latest.is_some() || collecting) {
            return SavedViewUpdate::Status(Some("Saved source switch on hold".into()));
        }
        if self
            .job
            .as_ref()
            .is_some_and(|job| job.handle.is_finished())
        {
            let job = self.job.take().unwrap();
            let prepared = job
                .handle
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("saved source preparation panicked")));
            if latest
                .as_ref()
                .is_some_and(|save| save.sequence == job.save.sequence)
            {
                return self.complete(job.save, prepared, run_tx);
            }
        }
        if let Some(save) = latest {
            self.failure = None;
            if self.job.is_none() {
                let root = self.root.clone();
                let visible = visible.clone();
                let candidate = save.clone();
                match thread::Builder::new()
                    .name("atc-saved-view".into())
                    .spawn(move || prepare(&root, &visible, &candidate))
                {
                    Ok(handle) => self.job = Some(Preparation { save, handle }),
                    Err(error) => return self.fail_if_current(&save, error),
                }
            }
            return Self::preparing();
        }
        if collecting {
            return Self::preparing();
        }
        SavedViewUpdate::Status(self.failure.clone().or_else(|| {
            // The view is usable meanwhile. Other contests become watched one by one.
            self.receipts
                .initialization()
                .map(|(ready, total)| format!("Initializing watches: {ready}/{total}").into())
        }))
    }

    fn complete(
        &mut self,
        save: SaveReceipt,
        prepared: io::Result<Option<FinalizedContestEntry>>,
        run_tx: &Sender<RunWorkerCommand>,
    ) -> SavedViewUpdate {
        if !self.receipts.is_current(save.sequence) {
            return Self::preparing();
        }
        if !save.results.is_registered() {
            return self.fail_if_current(&save, io::Error::other("contest generation expired"));
        }
        let session = match prepared.and_then(|entry| {
            entry
                .map(|entry| {
                    ContestSession::start_saved_view(
                        entry,
                        save.context.generation.clone(),
                        save.results.clone(),
                        run_tx.clone(),
                    )
                })
                .transpose()
        }) {
            Ok(session) => session,
            Err(error) => return self.fail_if_current(&save, error),
        };
        // Construction and subscription have succeeded. Compare order as the last step before
        // committing, including sends accepted while preparing or subscribing to the new view.
        if let Err(error) = validate(&save) {
            return self.fail_if_current(&save, error);
        }
        if !self.receipts.is_current(save.sequence) {
            return Self::preparing();
        }
        self.handled_through = save.sequence;
        self.failure = None;
        let source = SavedSource {
            target: save.target,
            path: save.path,
            language: save.language,
        };
        if let Some(session) = session {
            self.next = Some((session, source));
            SavedViewUpdate::Switch
        } else {
            SavedViewUpdate::Select(source)
        }
    }

    fn fail_if_current(&mut self, save: &SaveReceipt, error: io::Error) -> SavedViewUpdate {
        if !self.receipts.is_current(save.sequence) {
            return Self::preparing();
        }
        self.handled_through = save.sequence;
        self.failure = Some(
            format!(
                "Saved source switch failed for {}: {error}",
                save.target.scope.contest_id()
            )
            .into(),
        );
        SavedViewUpdate::Status(self.failure.clone())
    }

    fn preparing() -> SavedViewUpdate {
        SavedViewUpdate::Status(Some("Preparing saved source view…".into()))
    }
}

impl Drop for SavedViewSwitch {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            let _ = job.handle.join();
        }
    }
}

fn validate(save: &SaveReceipt) -> io::Result<()> {
    if save.origin != SaveOrigin::Notification
        || save.context.is_stale()
        || save.context.generation.scope() != &save.target.scope
        || !save.results.is_registered()
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "contest generation expired",
        ));
    }
    save.context.revalidate()?;
    if !save.context.watched_source_exists(&save.path)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "saved source no longer exists",
        ));
    }
    Ok(())
}

fn prepare(
    root: &Path,
    visible: &RunScope,
    save: &SaveReceipt,
) -> io::Result<Option<FinalizedContestEntry>> {
    validate(save)?;
    if visible == &save.target.scope {
        return Ok(None);
    }
    let contest_id = save.target.scope.contest_id();
    let destination = workspace::resolve_active_workspace_contest_path(root, contest_id)?;
    let request = ContestSwitchRequest {
        mutation: ContestSwitchMutation::Open,
        contest_id: contest_id.to_owned(),
        destination,
    };
    let entry = prepare_workspace_contest_entry(root, &request, &mut SilentContestReporter)
        .map_err(io::Error::other)?;
    let app_context = AppContext::Workspace {
        root: root.to_path_buf(),
    };
    let finalized = finalize_prepared_contest_entry(entry, &app_context)?;
    if !save
        .context
        .matches_view(&finalized.0.input.destination, &finalized.0.input.contest)?
    {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "contest changed during view preparation",
        ));
    }
    Ok(Some(finalized))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::watch_tui::{ContestEnvironment, WorkspaceRuns};
    #[cfg(not(target_os = "macos"))]
    use crate::commands::workspace_watch::StartupPoint;
    use crate::commands::workspace_watch::WorkspaceWatcher;
    use crate::tui::app::{RunPhase, WatchApp};
    use crate::tui::message::RunGeneration;
    #[cfg(not(target_os = "macos"))]
    use crate::watcher::{PROBE_NAME_FOR_TEST, WorkspaceFileWatcher};
    use std::fs;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct Fixture {
        session: ContestSession,
        runs: WorkspaceRuns,
        root: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let fixture = Self::build(|_, _, _| {});
            // These tests order view preparation against admissions. Native delivery can
            // lose that order to an initial or periodic fingerprint pass; it is covered by
            // `actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation`.
            fixture.watch(WorkspaceWatcher::isolate_from_backend);
            fixture
        }

        /// Starts the Workspace watcher like the first Open, with `hook` called during its
        /// initialization, then attaches the abc481 view to it. Native delivery stays on.
        #[cfg(not(target_os = "macos"))]
        fn with_startup(
            mut hook: impl FnMut(&Path, StartupPoint<'_>, &WorkspaceFileWatcher) + Send + 'static,
        ) -> Self {
            Self::build(move |root, runs, config| {
                let root_path = root.to_path_buf();
                let watcher = WorkspaceWatcher::start_with_startup_hook_for_test(
                    root,
                    config.runner.clone(),
                    runs.worker().unwrap().clone(),
                    Box::new(move |point, watcher| hook(&root_path, point, watcher)),
                )
                .unwrap();
                *runs.workspace_watcher.borrow_mut() = Some(watcher);
            })
        }

        fn build(prestart: impl FnOnce(&Path, &WorkspaceRuns, &crate::config::Config)) -> Self {
            let root = tempfile::tempdir().unwrap();
            fs::write(root.path().join(".atc-workspace.toml"), "version = 1\n").unwrap();
            for id in ["abc481", "abc482", "abc483"] {
                let task_id = format!("{id}_a");
                workspace::save_metadata(
                    &root.path().join(id),
                    &crate::model::Contest {
                        contest_id: id.into(),
                        problems: vec![crate::model::Problem {
                            index: "A".into(),
                            title: "Problem A".into(),
                            url: format!("https://atcoder.jp/contests/{id}/tasks/{task_id}"),
                            task_id,
                            sample_count: 0,
                        }],
                    },
                )
                .unwrap();
            }
            let runs = WorkspaceRuns::default();
            let config = crate::config::Config::parse("[watch]\ncross_contest = true\n").unwrap();
            let context = AppContext::from_launch_root(root.path()).unwrap();
            prestart(root.path(), &runs, &config);
            let input =
                super::super::PreparedWatchInput::load(&root.path().join("abc481"), Some("abc481"))
                    .unwrap();
            let session = ContestSession::start_entry(
                super::super::PreparedContestEntry {
                    input,
                    environment: ContestEnvironment::new(config),
                },
                &context,
                &runs,
            )
            .unwrap();
            // The opened contest is ready. These tests also save to the other contests,
            // which are indexed in the background.
            runs.workspace_watcher
                .borrow()
                .as_ref()
                .unwrap()
                .wait_initialized_for_test()
                .unwrap();
            Self {
                root,
                runs,
                session,
            }
        }

        fn watch<T>(&self, use_watcher: impl FnOnce(&WorkspaceWatcher) -> io::Result<T>) -> T {
            use_watcher(self.runs.workspace_watcher.borrow().as_ref().unwrap()).unwrap()
        }

        fn coordinator(&self) -> SavedViewSwitch {
            SavedViewSwitch::new(
                self.root.path().to_path_buf(),
                self.watch(|watcher| Ok(watcher.saves())),
                self.runs.saves_from.get(),
            )
        }

        fn write(&self, id: &str, content: &str) -> PathBuf {
            let source = self.root.path().join(id).join("A.py");
            fs::write(&source, content).unwrap();
            source
        }

        /// A write admitted as an ordinary notification.
        fn save(&self, switch: &SavedViewSwitch, id: &str) -> SaveReceipt {
            let before = switch.receipts.accepted_sequence();
            let source = self.write(id, &format!("print({before})\n"));
            self.watch(|watcher| watcher.notify_for_test(&source));
            switch.receipts.latest_after(before).0.unwrap_or_else(|| {
                panic!(
                    "{id} was not admitted as a notification: {}",
                    switch.receipts.describe_for_test()
                )
            })
        }

        fn visible(&self) -> &RunGeneration {
            &self.session.run_generation
        }

        fn poll(&self, switch: &mut SavedViewSwitch, blocked: bool) -> SavedViewUpdate {
            switch.update(
                SavedViewEvent::Poll { blocked },
                self.visible().scope(),
                &self.session.run_tx,
            )
        }

        fn pause_prepared(
            &self,
            switch: &mut SavedViewSwitch,
            save: SaveReceipt,
        ) -> mpsc::Sender<()> {
            let prepared = prepare(&switch.root, self.visible().scope(), &save).unwrap();
            let (release, wait) = mpsc::channel();
            let handle = thread::spawn(move || {
                wait.recv_timeout(Duration::from_secs(8)).unwrap();
                Ok(prepared)
            });
            switch.job = Some(Preparation { save, handle });
            release
        }
    }

    /// `progress` reports what it last observed while the stage is incomplete.
    #[track_caller]
    fn await_value<T>(stage: &str, mut progress: impl FnMut() -> Result<T, String>) -> T {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let observed = match progress() {
                Ok(value) => return value,
                Err(observed) => observed,
            };
            assert!(
                Instant::now() < deadline,
                "saved source navigation did not settle while {stage}: {observed}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn describe(update: &SavedViewUpdate, switch: &SavedViewSwitch) -> String {
        let update = match update {
            SavedViewUpdate::Status(status) => format!("status {status:?}"),
            SavedViewUpdate::Select(source) => {
                format!("select {}", source.target.scope.contest_id())
            }
            SavedViewUpdate::Switch => "switch".to_owned(),
        };
        format!(
            "last update={update}, preparing={:?}, handled through={}, {}",
            switch.job.as_ref().map(|job| job.save.sequence),
            switch.handled_through,
            switch.receipts.describe_for_test()
        )
    }

    #[track_caller]
    fn await_switch(fixture: &Fixture, switch: &mut SavedViewSwitch) {
        await_value("waiting for the view switch", || {
            match fixture.poll(switch, false) {
                SavedViewUpdate::Switch => Ok(()),
                update => Err(describe(&update, switch)),
            }
        });
    }

    #[test]
    fn newest_save_supersedes_a_view_prepared_for_an_earlier_contest() {
        let fixture = Fixture::new();
        let mut switch = fixture.coordinator();
        let older = fixture.save(&switch, "abc482");
        let release = fixture.pause_prepared(&mut switch, older.clone());
        let newest = fixture.save(&switch, "abc483");
        assert!(matches!(
            fixture.poll(&mut switch, false),
            SavedViewUpdate::Status(Some(_))
        ));
        release.send(()).unwrap();

        await_switch(&fixture, &mut switch);
        let (session, selection) = switch.take_next().unwrap();
        assert_eq!(session.input.contest.contest_id, "abc483");
        assert_eq!(session.run_generation.scope(), &newest.target.scope);
        assert_eq!(selection.target, newest.target);
        assert!(older.results.is_registered());
        assert!(fixture.session.results.is_registered());
        assert!(matches!(
            fixture.poll(&mut switch, false),
            SavedViewUpdate::Status(None)
        ));
    }

    #[test]
    fn recovered_write_runs_without_switching_even_when_its_notification_arrives_later() {
        let fixture = Fixture::new();
        let mut switch = fixture.coordinator();
        let source = fixture.write("abc482", "pass\n");
        fixture.watch(WorkspaceWatcher::recover_for_test);
        let recovered = await_value("waiting for the fingerprint pass", || {
            fixture
                .watch(|watcher| Ok(watcher.status().latest_save))
                .ok_or_else(|| switch.receipts.describe_for_test())
        });
        assert!(recovered.origin == SaveOrigin::Reconciliation);
        assert_eq!(recovered.target.scope.contest_id(), "abc482");

        // The run was really issued: its result reaches a view of the saved contest.
        let input =
            super::super::PreparedWatchInput::load(source.parent().unwrap(), Some("abc482"))
                .unwrap();
        let mut app = WatchApp::new_with_run_generation(
            &input.contest,
            recovered.context.generation.clone(),
            input.sample_counts,
            input.stress_cases,
            input.user_inputs,
        )
        .unwrap();
        // The subscription lasts only while its receiver does.
        let (tx, _rx) = mpsc::channel();
        app.attach_run_view(recovered.results.attach(tx).unwrap())
            .unwrap();
        await_value("waiting for the recovered run", || {
            app.apply_execution_updates();
            let phase = app.problems()[0].run.phase;
            (phase == RunPhase::NoSamples)
                .then_some(())
                .ok_or_else(|| format!("{phase:?}"))
        });

        for late_notification in [false, true] {
            if late_notification {
                fixture.watch(|watcher| watcher.notify_for_test(&source));
            }
            assert_eq!(switch.receipts.accepted_sequence(), recovered.sequence);
            assert!(matches!(
                fixture.poll(&mut switch, false),
                SavedViewUpdate::Status(None)
            ));
            assert!(switch.job.is_none());
            assert!(switch.take_next().is_none());
        }
    }

    #[test]
    fn latest_failure_keeps_current_view_and_never_reuses_the_earlier_candidate() {
        let fixture = Fixture::new();
        let mut switch = fixture.coordinator();
        let older = fixture.save(&switch, "abc482");
        let release = fixture.pause_prepared(&mut switch, older);
        let newest = fixture.save(&switch, "abc483");
        fs::remove_file(&newest.path).unwrap();
        release.send(()).unwrap();

        let failure = await_value("waiting for the preparation failure", || {
            match fixture.poll(&mut switch, false) {
                SavedViewUpdate::Status(Some(status)) if status.contains("failed") => Ok(status),
                SavedViewUpdate::Switch | SavedViewUpdate::Select(_) => {
                    panic!("invalid source changed the view")
                }
                update => Err(describe(&update, &switch)),
            }
        });
        assert!(failure.contains("abc483") && failure.contains("no longer exists"));
        assert!(switch.take_next().is_none());
        assert_eq!(fixture.session.input.contest.contest_id, "abc481");
        assert!(
            matches!(fixture.poll(&mut switch, false), SavedViewUpdate::Status(Some(status)) if status == failure)
        );
    }

    #[test]
    fn manual_commit_fences_in_flight_preparation_and_only_a_later_save_can_switch() {
        let fixture = Fixture::new();
        let mut switch = fixture.coordinator();
        let earlier = fixture.save(&switch, "abc482");
        let release = fixture.pause_prepared(&mut switch, earlier.clone());
        let deferred = fixture.save(&switch, "abc483");
        assert!(
            matches!(fixture.poll(&mut switch, true), SavedViewUpdate::Status(Some(status)) if status.contains("hold"))
        );
        switch.update(
            SavedViewEvent::ManualCommit,
            fixture.visible().scope(),
            &fixture.session.run_tx,
        );
        release.send(()).unwrap();
        await_value("draining the fenced preparation", || {
            let update = fixture.poll(&mut switch, false);
            assert!(matches!(update, SavedViewUpdate::Status(None)));
            match switch.job {
                None => Ok(()),
                Some(_) => Err(describe(&update, &switch)),
            }
        });
        assert_eq!(switch.handled_through, deferred.sequence);
        assert!(earlier.results.is_registered());
        assert!(deferred.results.is_registered());
        let next = fixture.save(&switch, "abc482");
        await_switch(&fixture, &mut switch);
        assert_eq!(switch.take_next().unwrap().1.target, next.target);
    }

    #[test]
    fn refresh_retirement_rejects_an_already_prepared_view() {
        let fixture = Fixture::new();
        let mut switch = fixture.coordinator();
        let prior = fixture.save(&switch, "abc482");
        let release = fixture.pause_prepared(&mut switch, prior.clone());
        fixture.watch(|watcher| watcher.pause("abc482"));
        release.send(()).unwrap();
        await_value("waiting for the expired generation", || {
            match fixture.poll(&mut switch, false) {
                SavedViewUpdate::Status(Some(status)) if status.contains("expired") => Ok(()),
                SavedViewUpdate::Switch | SavedViewUpdate::Select(_) => {
                    panic!("expired source changed the view")
                }
                update => Err(describe(&update, &switch)),
            }
        });
        assert!(switch.take_next().is_none());
        assert!(!prior.results.is_registered());
        assert!(fixture.session.results.is_registered());
    }

    /// Saves `ids` in order once the initial registrations are done, before any baseline,
    /// and waits until each notification is held for the first batch after Ready.
    #[cfg(not(target_os = "macos"))]
    fn saves_during_startup(
        ids: [&'static str; 2],
    ) -> impl FnMut(&Path, StartupPoint<'_>, &WorkspaceFileWatcher) + Send + 'static {
        let mut pending = true;
        move |root, point, watcher| {
            if pending && matches!(point, StartupPoint::Registered) {
                pending = false;
                for (i, id) in ids.into_iter().enumerate() {
                    let source = root.join(id).join("A.py");
                    fs::write(&source, format!("print({i})\n")).unwrap();
                    watcher.wait_received_for_test(&source);
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[track_caller]
    fn await_startup_saves(switch: &SavedViewSwitch) -> SaveReceipt {
        await_value("waiting for the saves made during startup", || match switch
            .receipts
            .latest_after(0)
            .0
        {
            Some(save) if save.sequence == 2 => Ok(save),
            _ => Err(switch.receipts.describe_for_test()),
        })
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn saves_during_startup_switch_to_the_latest_contest_after_ready() {
        let fixture = Fixture::with_startup(saves_during_startup(["abc482", "abc483"]));
        let mut switch = fixture.coordinator();
        let latest = await_startup_saves(&switch);
        assert!(latest.origin == SaveOrigin::Notification);
        assert_eq!(latest.target.scope.contest_id(), "abc483");

        await_switch(&fixture, &mut switch);
        let (session, selection) = switch.take_next().unwrap();
        assert_eq!(session.input.contest.contest_id, "abc483");
        assert_eq!(selection.target, latest.target);
        // Each save was admitted once, and no later delivery admits it again.
        fixture.watch(|watcher| watcher.settle_native_for_test(fixture.root.path()));
        assert_eq!(switch.receipts.accepted_sequence(), 2);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_manual_switch_after_ready_fences_saves_made_during_startup() {
        let fixture = Fixture::with_startup(saves_during_startup(["abc482", "abc483"]));
        let mut switch = fixture.coordinator();
        await_startup_saves(&switch);
        switch.update(
            SavedViewEvent::ManualCommit,
            fixture.visible().scope(),
            &fixture.session.run_tx,
        );
        assert!(matches!(
            fixture.poll(&mut switch, false),
            SavedViewUpdate::Status(None)
        ));
        assert!(switch.job.is_none());
        assert!(switch.take_next().is_none());

        let next = fixture.save(&switch, "abc482");
        await_switch(&fixture, &mut switch);
        assert_eq!(switch.take_next().unwrap().1.target, next.target);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_startup_save_recovered_after_a_lost_notification_runs_without_switching() {
        let fixture = Fixture::with_startup(|root, point, watcher| {
            if matches!(point, StartupPoint::BaselineTaken) {
                let directory = root.join("abc482");
                fs::write(directory.join("A.py"), "pass\n").unwrap();
                // Wait for a later change in the same directory, then lose both.
                fs::write(directory.join(PROBE_NAME_FOR_TEST), "probe").unwrap();
                watcher.wait_probe_for_test();
                watcher.lose_received_for_test();
            }
        });
        let mut switch = fixture.coordinator();
        let source = fixture.root.path().join("abc482").join("A.py");
        fixture.watch(WorkspaceWatcher::recover_for_test);
        let recovered = await_value("waiting for the fingerprint pass", || {
            fixture
                .watch(|watcher| Ok(watcher.status().latest_save))
                .ok_or_else(|| switch.receipts.describe_for_test())
        });
        assert!(recovered.origin == SaveOrigin::Reconciliation);
        assert_eq!(recovered.target.scope.contest_id(), "abc482");

        for late_notification in [false, true] {
            if late_notification {
                fixture.watch(|watcher| watcher.notify_for_test(&source));
            }
            assert_eq!(switch.receipts.accepted_sequence(), recovered.sequence);
            assert!(matches!(
                fixture.poll(&mut switch, false),
                SavedViewUpdate::Status(None)
            ));
            assert!(switch.job.is_none());
            assert!(switch.take_next().is_none());
        }
    }

    #[test]
    fn a_reopened_view_never_offers_saves_from_before_or_during_home() {
        let fixture = Fixture::new();
        let switch = fixture.coordinator();
        fixture.save(&switch, "abc482");
        drop(switch);
        let Fixture {
            session,
            mut runs,
            root,
        } = fixture;
        runs.return_home(session).unwrap();
        // Saved in Home: absorbed into the baseline without a receipt.
        let home = root.path().join("abc483/A.py");
        fs::write(&home, "print('home')\n").unwrap();
        let watcher = runs.workspace_watcher.borrow();
        let receipts = watcher.as_ref().unwrap().saves();
        watcher.as_ref().unwrap().notify_for_test(&home).unwrap();
        assert_eq!(receipts.accepted_sequence(), 1);
        drop(watcher);

        let context = AppContext::from_launch_root(root.path()).unwrap();
        let session = super::super::start_home_entry(
            super::super::PreparedContestEntry {
                input: super::super::PreparedWatchInput::load(
                    &root.path().join("abc481"),
                    Some("abc481"),
                )
                .unwrap(),
                environment: ContestEnvironment::new(
                    crate::config::Config::parse("[watch]\ncross_contest = true\n").unwrap(),
                ),
            },
            &context,
            &mut runs,
        )
        .unwrap();
        assert_eq!(runs.saves_from.get(), 1);
        let fixture = Fixture {
            session,
            runs,
            root,
        };
        let mut switch = fixture.coordinator();
        assert!(matches!(
            fixture.poll(&mut switch, false),
            SavedViewUpdate::Status(None)
        ));
        let save = fixture.save(&switch, "abc483");
        assert_eq!(save.sequence, 2);
        await_switch(&fixture, &mut switch);
        let (session, _) = switch.take_next().unwrap();
        assert_eq!(session.run_generation.scope().contest_id(), "abc483");
    }

    /// The status line reports the background initialization while the view is usable, and
    /// clears when every contest is watched.
    #[test]
    fn the_status_line_shows_watch_initialization_until_every_contest_is_ready() {
        use crate::commands::attempt_executor::RunContext;
        use crate::commands::watch_worker::RunWorker;
        use crate::commands::workspace_watch::StartupPoint as Point;

        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join(".atc-workspace.toml"), "version = 1\n").unwrap();
        let contests: Vec<_> = ["abc481", "abc482", "abc483"]
            .into_iter()
            .map(|id| {
                let task_id = format!("{id}_a");
                let contest = crate::model::Contest {
                    contest_id: id.into(),
                    problems: vec![crate::model::Problem {
                        index: "A".into(),
                        title: "Problem A".into(),
                        url: format!("https://atcoder.jp/contests/{id}/tasks/{task_id}"),
                        task_id,
                        sample_count: 0,
                    }],
                };
                workspace::save_metadata(&root.path().join(id), &contest).unwrap();
                contest
            })
            .collect();
        let (reached, reach) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        // Held once, at the first baseline of the last contest.
        let mut hold = Some((reached, std::sync::Mutex::new(released)));
        let worker = Arc::new(RunWorker::start_workspace().unwrap());
        let watcher = WorkspaceWatcher::start_with_startup_hook_for_test(
            root.path(),
            crate::config::RunnerConfig::default(),
            worker.clone(),
            Box::new(move |point, _| {
                if let Point::Baseline(path) = point
                    && path.parent().unwrap().ends_with("abc483")
                    && let Some((reached, released)) = hold.take()
                {
                    let _ = reached.send(());
                    let _ = released
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(8));
                }
            }),
        )
        .unwrap();
        // The background holds at the last contest's baselines.
        reach.recv_timeout(Duration::from_secs(8)).unwrap();
        // Any visible scope: only a save would be compared with it. A contest outside the
        // Workspace, since the watcher registers the Workspace contests itself.
        let outside = tempfile::tempdir().unwrap();
        let mut visible_contest = contests[0].clone();
        visible_contest.contest_id = "abc999".into();
        visible_contest.problems[0].task_id = "abc999_a".into();
        visible_contest.problems[0].url =
            "https://atcoder.jp/contests/abc999/tasks/abc999_a".into();
        let destination = outside.path().join("abc999");
        workspace::save_metadata(&destination, &visible_contest).unwrap();
        let (visible, _results) = worker
            .register_retained(
                RunContext::new(
                    destination,
                    &visible_contest,
                    crate::config::RunnerConfig::default(),
                    None,
                )
                .unwrap(),
            )
            .unwrap();
        let run_tx = worker.sender();
        let mut switch = SavedViewSwitch::new(root.path().to_path_buf(), watcher.saves(), 0);
        let mut poll = || {
            switch.update(
                SavedViewEvent::Poll { blocked: false },
                visible.scope(),
                &run_tx,
            )
        };
        // Published per slice: the count may still be the one before the held slice.
        let shown = match poll() {
            SavedViewUpdate::Status(Some(status)) => status.to_string(),
            _ => panic!("the status line shows no initialization"),
        };
        assert!(
            ["0/3", "1/3", "2/3"]
                .map(|count| format!("Initializing watches: {count}"))
                .contains(&shown),
            "{shown}"
        );
        release.send(()).unwrap();
        watcher.wait_initialized_for_test().unwrap();
        assert!(matches!(poll(), SavedViewUpdate::Status(None)));
        drop(switch);
        watcher.stop().unwrap();
        Arc::into_inner(worker).unwrap().stop_and_join().unwrap();
    }
}
