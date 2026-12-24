//! What is debugged across contest views, Workspace Home, and the end of atc, with the real run
//! worker, watcher, and contest sessions. The debugger is a stand-in, and no program runs.

use super::*;
use crate::commands::controlled_runs::ControlledRuns;
use crate::debugger::{EndKind, Event, Reclaim, SourceContent};
use crate::source_name::SourceName;
use crate::tui::debug_hub::stand_in::{self, StandIn, StandInSession};
use crate::tui::message::RunScope;
use crate::tui::{SessionExit, TerminalEvent, poll_debug, test_key_press};

/// Has the fixture that a Refresh reads.
const RELOADED: &str = "abc466";
const OTHER: &str = "abc481";

/// A Workspace with two contests, each with the problem A in Python.
struct Bench {
    root: tempfile::TempDir,
    context: AppContext,
    config: Config,
    world: Rc<StandIn>,
    attempts: ControlledRuns,
    runs: WorkspaceRuns,
}

impl Bench {
    fn new(cross_contest: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        write_empty_workspace(root.path());
        let attempts = ControlledRuns::start();
        let (world, hub) = StandIn::with_generations(attempts.generations());
        for id in [RELOADED, OTHER] {
            let contest = root.path().join(id);
            save_healthy_contest(&contest, id);
            std::fs::write(contest.join("A.py"), "pass\n").unwrap();
            world.write(stand_in::path(id, "A.py"), "1");
        }
        let runs = WorkspaceRuns {
            debug: Rc::new(RefCell::new(hub)),
            ..WorkspaceRuns::default()
        };
        assert!(runs.worker.set(attempts.worker()).is_ok());
        Self {
            context: AppContext::from_launch_root(root.path()).unwrap(),
            config: Config::parse(&format!("[watch]\ncross_contest = {cross_contest}\n")).unwrap(),
            root,
            world,
            attempts,
            runs,
        }
    }

    fn entry(&self, id: &str) -> PreparedContestEntry {
        PreparedContestEntry {
            input: PreparedWatchInput::load(&self.root.path().join(id), Some(id)).unwrap(),
            environment: ContestEnvironment::new(self.config.clone()),
        }
    }

    fn open(&mut self, id: &str) -> ContestSession {
        start_home_entry(self.entry(id), &self.context, &mut self.runs).unwrap()
    }

    fn switch(&self, from: ContestSession, id: &str) -> ContestSession {
        switch_to_prepared_contest(from, self.entry(id), &self.context, &self.runs).unwrap()
    }

    /// Reloads the contest of `session`, which is [`RELOADED`].
    fn refresh(&self, session: ContestSession) -> ContestSession {
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        let prepared = crate::commands::refresh::prepare_refresh(
            &self.root.path().join(RELOADED),
            RELOADED,
            false,
            &crate::atcoder::AtCoderClient::fixture(fixtures),
            &mut crate::ui::NullReporter,
        )
        .unwrap();
        rebuild_active_contest_session_after_refresh(
            session,
            prepared,
            crate::tui::RefreshResumeState::default(),
            &self.context,
            &self.runs,
        )
        .unwrap()
        .session
    }

    /// Debugs the sample 1 of A in the contest of `session`.
    #[track_caller]
    fn debug(&self, session: &ContestSession) -> Rc<StandInSession> {
        let scope = session.run_generation.scope();
        let target = stand_in::target(scope, "A", "A.py", 1);
        let started = self.world.started();
        (self.runs.debug.borrow_mut()).start(target).unwrap();
        self.poll();
        assert_eq!(self.world.started(), started + 1);
        self.assert_state(&format!("running {}/A.py#1", scope.contest_id()));
        self.world.last()
    }

    /// The end of a turn of the view.
    fn poll(&self) {
        poll_debug(&self.runs.debug, &VecDeque::new());
    }

    #[track_caller]
    fn assert_state(&self, state: &str) {
        assert_eq!(self.runs.debug.borrow().describe(), state);
    }

    /// Asks for the normal test of A in the contest of `session`, as after a save.
    fn request_test(&self, session: &ContestSession) -> RunRequest {
        let generation = &session.run_generation;
        let request = generation.samples_request(
            &stand_in::task_id(generation.scope().contest_id(), "A"),
            SourceName::primary_fixture("A", Language::Python),
            false,
            Instant::now(),
        );
        let command = RunWorkerCommand::Run(request.clone());
        session.run_tx.send(command).unwrap();
        request
    }

    /// Saves A of `id`, and returns after the Workspace watcher asked for its test.
    fn save(&self, id: &str, content: &str) {
        let watcher = self.runs.workspace_watcher.borrow();
        let watcher = watcher.as_ref().unwrap();
        watcher.settle_native_for_test(self.root.path()).unwrap();
        let before = watcher.saves().accepted_sequence();
        std::fs::write(self.root.path().join(id).join("A.py"), content).unwrap();
        watcher.settle_native_for_test(self.root.path()).unwrap();
        assert_eq!(watcher.saves().accepted_sequence(), before + 1);
    }

    /// The next normal test is one of `scope`, and nothing follows it.
    #[track_caller]
    fn runs_one(&self, scope: &RunScope) -> RunRequest {
        let run = self.attempts.next();
        assert_eq!(run.request.target.scope, *scope);
        run.finish();
        self.attempts.assert_none_started();
        run.request
    }

    /// Runs the whole of atc from `session` on until it ends.
    fn run_atc(&mut self, session: ContestSession, terminal: &mut Terminal) -> io::Result<()> {
        let mut runtime = WorkspaceRuntime {
            app_context: self.context.clone(),
            submissions: SubmissionLifetimeSpy {
                hub: crate::tui::SubmissionHub::new(),
                probe: terminal.probe.clone(),
            },
            location: RootLocation::Contest(session),
            runs: std::mem::take(&mut self.runs),
        };
        let mut preferences = crate::tui::FrontendPreferences::default();
        let result = run_workspace_runtime(&mut runtime, terminal, &mut preferences, || None);
        assert!(terminal.inputs.is_empty(), "atc ended too early");
        let WorkspaceRuntime { location, runs, .. } = runtime;
        self.runs = runs;
        if let RootLocation::Contest(session) = location {
            session.shutdown().unwrap();
        }
        result.map(|WorkspaceExit::Quit| ())
    }

    /// Checks that no normal test was started that the test did not take.
    #[track_caller]
    fn finish(self) {
        let Self {
            world,
            attempts,
            mut runs,
            ..
        } = self;
        world.finish();
        runs.stop_workspace_watch().unwrap();
        drop(runs.worker.take());
        attempts.stop();
    }
}

type Input = Box<dyn FnOnce() -> io::Result<Option<TerminalEvent>>>;

/// Leaves the first view with `exit`. Each time atc waits for an input after that, the next one of
/// `inputs` is called; atc must not wait more often.
struct Terminal {
    exit: Option<io::Result<SessionExit>>,
    debug: Rc<RefCell<DebugHub>>,
    inputs: VecDeque<Input>,
    event: Option<TerminalEvent>,
    probe: RootApplicationProbe,
}

impl Terminal {
    fn new(bench: &Bench, exit: io::Result<SessionExit>) -> Self {
        Self {
            exit: Some(exit),
            debug: Rc::clone(&bench.runs.debug),
            inputs: VecDeque::new(),
            event: None,
            probe: RootApplicationProbe::default(),
        }
    }

    fn then(mut self, input: impl FnOnce() -> io::Result<Option<TerminalEvent>> + 'static) -> Self {
        self.inputs.push_back(Box::new(input));
        self
    }
}

impl RootTerminalLifetime for Terminal {
    fn mouse_mode_label(&self) -> &'static str {
        "test"
    }
    fn mouse_trace_line(&self) -> Option<String> {
        None
    }
    fn restore(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl crate::tui::HomeTerminal for Terminal {
    fn draw_home(&mut self, _: &mut dyn FnMut(&mut ratatui::Frame<'_>)) -> io::Result<()> {
        Ok(())
    }
    fn finish_home_redraw(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn note_home_resize(&mut self) {}
    fn poll_home(&mut self, _: Duration) -> io::Result<bool> {
        let input = self.inputs.pop_front().expect("atc waits for an input");
        self.event = input()?;
        Ok(self.event.is_some())
    }
    fn read_home(&mut self) -> io::Result<TerminalEvent> {
        Ok(self.event.take().unwrap())
    }
}

impl WorkspaceTerminal for Terminal {
    fn run_contest_frontend<R>(
        &mut self,
        _session: &mut ContestSession,
        _app_context: &AppContext,
        _preferences: &mut crate::tui::FrontendPreferences,
        _submissions: &mut crate::tui::SubmissionHub,
        mut frontend: crate::tui::SessionFrontend<R>,
    ) -> io::Result<SessionExit>
    where
        R: FnMut(&str) -> crate::tui::ContestSwitchResolution,
    {
        let debug = frontend.take_debug().expect("the view lets it go on");
        assert!(Rc::ptr_eq(&debug, &self.debug));
        self.exit.take().expect("only one view is shown")
    }
}

/// What ends the generation of the debugged contest.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Leave {
    Home,
    Switch,
    Refresh,
}

/// The end of the session can be reported right before the contest is left, or long after a new
/// generation of it accepts saves. In no order does a test of the old generation start again, and
/// those of the new one never wait for the end.
#[test]
fn leaving_the_debugged_contest_runs_only_the_tests_of_its_new_generation() {
    for (cross_contest, leave) in [
        (false, Leave::Home),
        (false, Leave::Switch),
        (false, Leave::Refresh),
        (true, Leave::Home),
        (true, Leave::Refresh),
    ] {
        for ends_before in [true, false] {
            eprintln!("cross contest: {cross_contest}, {leave:?}, ends before: {ends_before}");
            let mut bench = Bench::new(cross_contest);
            let session = bench.open(RELOADED);
            assert_eq!(session.workspace_watched, cross_contest);
            let debugged = bench.debug(&session);
            let old = session.run_generation.scope().clone();
            bench.request_test(&session);
            let running = bench.attempts.next();
            if ends_before {
                debugged.complete(EndKind::Finished);
            }

            let session = match leave {
                Leave::Home => {
                    bench.runs.return_home(session).unwrap();
                    bench.open(RELOADED)
                }
                Leave::Switch => {
                    let other = bench.switch(session, OTHER);
                    bench.switch(other, RELOADED)
                }
                Leave::Refresh => bench.refresh(session),
            };
            assert_eq!((debugged.ends.get(), debugged.forces.get()), (1, 0));
            assert!(running.is_cancelled());
            bench.attempts.assert_none_started();
            let new = session.run_generation.scope();
            assert_ne!(*new, old);
            let runs_at_once = || {
                let request = bench.request_test(&session);
                assert_eq!(bench.runs_one(new), request);
            };
            runs_at_once();
            bench.poll();
            if !ends_before {
                bench.assert_state("ending abc466/A.py#1");
                runs_at_once();
                debugged.complete(EndKind::EndedByCaller);
                bench.poll();
            }
            bench.assert_state("nothing");
            runs_at_once();

            bench.runs.return_home(session).unwrap();
            bench.finish();
        }
    }
}

#[test]
fn debugging_goes_on_while_another_contest_is_shown_and_reloaded() {
    let mut bench = Bench::new(true);
    let session = bench.open(OTHER);
    let scope = session.run_generation.scope().clone();
    let debugged = bench.debug(&session);

    let session = bench.switch(session, RELOADED);
    for content in ["pass # 1\n", "pass # 2\n"] {
        bench.save(OTHER, content);
        bench.runs_one(&scope);
    }
    let session = bench.refresh(session);
    bench.poll();
    bench.assert_state("running abc481/A.py#1");
    assert_eq!(debugged.ends.get(), 0);
    bench.attempts.assert_none_started();

    let session = bench.switch(session, OTHER);
    assert_eq!(*session.run_generation.scope(), scope);
    bench.assert_state("running abc481/A.py#1");
    debugged.complete(EndKind::Finished);
    bench.poll();
    let result = "result abc481/A.py#1: Finished";
    bench.assert_state(result);

    let session = bench.switch(session, RELOADED);
    let session = bench.refresh(session);
    bench.poll();
    let session = bench.switch(session, OTHER);
    bench.poll();
    bench.assert_state(result);
    assert!(!debugged.dropped.get(), "the result keeps the session");
    bench.runs.return_home(session).unwrap();
    bench.assert_state("nothing");
    assert_eq!(debugged.ends.get(), 0);
    bench.finish();
}

/// From the files on the disk to what is told, for both kinds of Watch. What a source contains is
/// what the stand-in says; the watchers only say when to look.
#[test]
fn saves_and_removals_reach_the_debugging_in_both_watches() {
    for cross_contest in [false, true] {
        let mut bench = Bench::new(cross_contest);
        let session = bench.open(OTHER);
        assert_eq!(session.workspace_watched, cross_contest);
        let scope = session.run_generation.scope().clone();
        let debugged = bench.debug(&session);
        debugged.publish("1");
        let file = bench.root.path().join(OTHER).join("A.py");
        let known = stand_in::path(OTHER, "A.py");
        let mut count = 0;
        let mut write = |bench: &Bench, content: Option<&str>| {
            count += 1;
            if let Some(content) = content {
                bench.world.write(known.clone(), content);
                std::fs::write(&file, format!("pass # {count}\n")).unwrap();
            } else {
                bench.world.set(known.clone(), SourceContent::Missing);
                std::fs::remove_file(&file).unwrap();
            }
        };
        let told = |bench: &Bench, state: &str| {
            SavedViewTerminal::wait(state, || {
                bench.poll();
                (bench.runs.debug.borrow().describe() == state).then_some(())
            });
        };
        let (same, outdated) = ("running abc481/A.py#1", "running abc481/A.py#1!");
        for (content, state) in [
            (Some("2"), outdated),
            (Some("1"), same),
            (None, outdated),
            (Some("1"), same),
        ] {
            write(&bench, content);
            told(&bench, state);
            // The watcher of a normal Watch leaves the tests to its view.
            if cross_contest && content.is_some() {
                bench.runs_one(&scope);
            }
        }
        if !cross_contest {
            bench.runs.return_home(session).unwrap();
            debugged.complete(EndKind::EndedByCaller);
            bench.poll();
            bench.finish();
            continue;
        }

        // Nobody looks at it now.
        let session = bench.switch(session, RELOADED);
        for (content, state) in [("2", outdated), ("1", same), ("3", outdated)] {
            write(&bench, Some(content));
            told(&bench, state);
            bench.runs_one(&scope);
        }
        debugged.complete(EndKind::Finished);
        told(&bench, "result abc481/A.py#1!: Finished");
        write(&bench, Some("1"));
        told(&bench, "result abc481/A.py#1: Finished");
        bench.runs_one(&scope);
        bench.runs.return_home(session).unwrap();
        bench.finish();
    }
}

#[test]
fn a_contest_that_disappears_ends_its_debugging_with_the_reason() {
    let mut bench = Bench::new(true);
    let session = bench.open(OTHER);
    let debugged = bench.debug(&session);
    let session = bench.switch(session, RELOADED);
    std::fs::remove_dir_all(bench.root.path().join(OTHER)).unwrap();
    SavedViewTerminal::wait("noticing the removed contest", || {
        bench.poll();
        (debugged.ends.get() == 1).then_some(())
    });
    bench.assert_state("ending abc481/A.py#1");
    debugged.complete(EndKind::EndedByCaller);
    bench.poll();
    bench.assert_state("result abc481/A.py#1: generation ended");
    bench.runs.return_home(session).unwrap();
    bench.finish();
}

#[test]
fn an_input_that_waits_comes_before_the_next_step() {
    let mut bench = Bench::new(false);
    let session = bench.open(OTHER);
    let target = stand_in::target(session.run_generation.scope(), "A", "A.py", 1);
    let debug = Rc::clone(&bench.runs.debug);
    debug.borrow_mut().start(target).unwrap();
    poll_debug(&debug, &VecDeque::from([test_key_press('j')]));
    assert_eq!(bench.world.started(), 0);
    poll_debug(&debug, &VecDeque::new());
    assert_eq!(bench.world.started(), 1);
    bench.runs.return_home(session).unwrap();
    bench.finish();
}

#[test]
fn workspace_home_does_not_wait_for_the_end_and_takes_it_later() {
    for cross_contest in [false, true] {
        let mut bench = Bench::new(cross_contest);
        let session = bench.open(OTHER);
        let debugged = bench.debug(&session);
        bench.request_test(&session);
        let running = bench.attempts.next();
        let (first, second) = (Rc::clone(&debugged), Rc::clone(&bench.runs.debug));
        let mut terminal = Terminal::new(&bench, Ok(SessionExit::ReturnToWorkspaceHome))
            .then(move || {
                assert_eq!((first.ends.get(), first.forces.get()), (1, 0));
                first.complete(EndKind::EndedByCaller);
                Ok(None)
            })
            .then(move || {
                assert_eq!(second.borrow().describe(), "nothing");
                Ok(Some(test_key_press('q')))
            });
        bench.run_atc(session, &mut terminal).unwrap();
        assert!(running.is_cancelled());
        assert_eq!(debugged.forces.get(), 0);
        // Nothing is debugged any more, so this end of atc is the usual one.
        assert_eq!(terminal.probe.submission_stops.get(), 0);
        bench.finish();
    }
}

/// Which `q` forces the end is up to `tui::debug_exit`, whose tests move the time.
#[test]
fn the_end_of_atc_waits_for_the_session_and_starts_no_test() {
    for cross_contest in [false, true] {
        let mut bench = Bench::new(cross_contest);
        let session = bench.open(OTHER);
        let debugged = bench.debug(&session);
        bench.request_test(&session);
        let running = bench.attempts.next();
        let mut terminal = Terminal::new(&bench, Ok(SessionExit::Quit));
        let probe = terminal.probe.clone();
        let (first, last) = (Rc::clone(&debugged), Rc::clone(&debugged));
        terminal = terminal
            .then(move || {
                assert_eq!((first.ends.get(), first.forces.get()), (1, 0));
                assert_eq!(probe.submission_stops.get(), 1);
                Ok(Some(test_key_press('j')))
            })
            .then(move || {
                assert_eq!((last.ends.get(), last.forces.get()), (1, 0));
                last.complete(EndKind::EndedByCaller);
                Ok(None)
            });
        bench.run_atc(session, &mut terminal).unwrap();
        bench.assert_state("nothing");
        assert_eq!((debugged.ends.get(), debugged.forces.get()), (1, 0));
        assert!(debugged.dropped.get());
        // Its worker was asked to stop. That waits for the worker.
        bench.finish();
        assert!(running.is_cancelled());
    }
}

/// Fails if something is written while the screen of atc is still there.
struct AfterTheScreen {
    restores: Rc<Cell<usize>>,
    text: Vec<u8>,
}

impl Write for AfterTheScreen {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        assert_eq!(self.restores.get(), 1);
        self.text.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether atc was started in a Workspace or shows Global Home first.
#[test]
fn what_may_still_run_is_explained_in_the_terminal_after_the_end() {
    let root = tempfile::tempdir().unwrap();
    write_empty_workspace(root.path());
    for (from_global_home, is_left) in [(false, true), (false, false), (true, true), (true, false)]
    {
        let (world, mut hub) = StandIn::new();
        let generation = RunGeneration::new(OTHER);
        hub.generations().registered(generation.scope());
        let target = stand_in::target(generation.scope(), "A", "A.cpp", 1);
        hub.start(target).unwrap();
        hub.poll(Instant::now());
        let reclaim = if is_left {
            Reclaim::Unconfirmed {
                directory: Some("kept-files".into()),
                detail: "still running: process 5".into(),
            }
        } else {
            Reclaim::Reclaimed
        };
        world.last().complete_with(EndKind::Finished, reclaim);

        let probe = BareApplicationProbe::default();
        let terminal = BareTerminalSpy::new([vec![test_key_press('q')]], probe.clone());
        let mut runtime = WorkspaceRuntime::from_location(
            AppContext::from_launch_root(root.path()).unwrap(),
            RootLocation::WorkspaceHome,
        );
        runtime.runs.debug = Rc::new(RefCell::new(hub));
        let mut preferences = crate::tui::FrontendPreferences::default();
        let mut stderr = AfterTheScreen {
            restores: Rc::clone(&probe.terminal_restores),
            text: Vec::new(),
        };
        let start = || Ok(terminal);
        if from_global_home {
            run_bare_application_with(
                &mut AppLocation::Workspace(runtime),
                &mut preferences,
                Err("Registry unavailable in this test"),
                start,
                |_| panic!("a Workspace is open"),
                |_| panic!("a Workspace is open"),
                &mut stderr,
            )
        } else {
            run_root_application(&mut runtime, &mut preferences, start, &mut stderr)
        }
        .unwrap();
        world.finish();
        let text = String::from_utf8(stderr.text).unwrap();
        if is_left {
            for part in [
                "atc: could not confirm that every process of the session ended: still running: \
                 process 5\n",
                "atc: Its files were kept in kept-files\n",
                "atc: No new debug session starts while its program may still run.",
            ] {
                assert_eq!(text.matches(part).count(), 1, "{text}");
            }
        } else {
            assert_eq!(text, "");
        }
    }
}

#[test]
fn without_a_terminal_the_end_is_forced_and_still_waited_for() {
    let mut bench = Bench::new(false);
    let session = bench.open(OTHER);
    let debugged = bench.debug(&session);
    let last = Rc::clone(&debugged);
    let failed = Err(io::Error::other("the view failed"));
    let mut terminal = Terminal::new(&bench, failed).then(move || {
        assert_eq!((last.ends.get(), last.forces.get()), (1, 0));
        // More than one poll takes.
        for _ in 0..100 {
            last.add(Event::Note(String::new()));
        }
        last.complete(EndKind::EndedByCaller);
        Err(io::Error::other("the terminal is gone"))
    });
    let error = bench.run_atc(session, &mut terminal).unwrap_err();
    assert_eq!(error.to_string(), "the view failed");
    assert_eq!((debugged.ends.get(), debugged.forces.get()), (1, 1));
    assert_eq!(debugged.pending(), 0);
    bench.assert_state("nothing");
    bench.finish();
}
