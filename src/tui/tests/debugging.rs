//! The keys that debug a sample, and what the screen shows of it. The debugger is a stand-in, the
//! tests move the time, and no program and no thread runs.

use super::*;
use crate::debugger::{EndKind, Event, ExecutionGeneration, PrepareStep, Reclaim};
use crate::source_name::SourceName;
use crate::tui::app::{CaseSelection, DetailTab};
use crate::tui::debug_hub::DebugHub;
use crate::tui::debug_hub::stand_in::{StandIn, StandInSession, task_id};
use crate::tui::debug_keys::{DebugInput, HeldKeys};
use crate::tui::message::TestEvent;

mod bars;
mod details;
mod divider;
mod footer;
mod saves;
mod tabs;
mod variables;

/// Long enough between two presses of a key.
const GAP: Duration = Duration::from_millis(1200);
const CONTEST: &str = "abc400";
const OTHER_CONTEST: &str = "abc399";
const D: usize = 3;
const E: usize = 4;

/// The source that the programs are built from.
const BUILT: &str = "1";

const FIRST: ExecutionGeneration = ExecutionGeneration(1);
const SECOND: ExecutionGeneration = ExecutionGeneration(2);

fn char(character: char) -> KeyCode {
    KeyCode::Char(character)
}

fn contest(id: &str) -> Contest {
    Contest {
        contest_id: id.into(),
        problems: [
            ("A", "One"),
            ("B", "Two"),
            ("C", "Three"),
            ("D", "Distance"),
            ("E", "Edges"),
        ]
        .map(|(index, title)| Problem {
            index: index.into(),
            title: title.into(),
            task_id: task_id(id, index),
            url: String::new(),
            sample_count: 3,
        })
        .into(),
    }
}

/// Everything that can take a key before the debugging does.
struct Dialogs {
    palette: CommandPalette,
    refresh: RefreshContestController,
    source: OpenSourceController,
    submit: SubmitController,
    submissions: SubmissionHub,
    templates: EditorTargetController,
    switch: ContestSwitchController<'static>,
    editor: RecordingSourceEditor,
    creator: RecordingSourceCreator,
}

impl Dialogs {
    fn new(destination: &Path) -> Self {
        // Its borrowed parts live as long as the test process.
        let destination: &Path = Box::leak(destination.into());
        let context = Box::leak(Box::new(workspace_context(destination)));
        let resolve = Box::leak(Box::new(|_: &str| {
            ContestSwitchResolution::rejected(None, "invalid".into())
        }));
        Self {
            palette: CommandPalette::default(),
            refresh: RefreshContestController::new(
                CONTEST,
                Arc::new(|_| Ok(())),
                Arc::new(|| Ok(false)),
                None,
            ),
            source: OpenSourceController::new(destination, Language::Cpp),
            submit: SubmitController::new(
                destination,
                Language::Cpp,
                PythonRuntime::CPython,
                configured_auth(),
            ),
            submissions: SubmissionHub::new(),
            templates: editor_target_controller(destination, Language::Cpp, destination),
            switch: ContestSwitchController::new(
                context,
                destination,
                resolve,
                successful_create_task(),
            ),
            editor: RecordingSourceEditor::new(EditorLaunchMode::External),
            creator: RecordingSourceCreator::new(""),
        }
    }

    fn has_window(&self) -> bool {
        super::super::has_window(
            &self.switch,
            &self.refresh,
            &self.submit,
            &self.source,
            &self.templates,
            &self.palette,
        )
    }

    /// Any of them, or the help about the keys.
    fn is_open(&self, app: &WatchApp) -> bool {
        self.has_window() || app.shortcut_help_visible()
    }
}

/// The Watch as one contest session has it, with the keys and the drawings of its loop.
struct Watch {
    world: Rc<StandIn>,
    hub: RefCell<DebugHub>,
    contest: Contest,
    generation: RunGeneration,
    app: WatchApp,
    keys: HeldKeys,
    now: Instant,
    run_tx: Sender<RunWorkerCommand>,
    run_rx: Receiver<RunWorkerCommand>,
    dialogs: Dialogs,
    destination: tempfile::TempDir,
    layout: detail_layout::DetailLayout,
    drag: DetailScrollbarDragState,
    info: view::RenderInfo,
    /// The size of the last [`Self::screen`].
    size: (u16, u16),
    mouse: MouseMode,
}

impl Watch {
    /// The sample 2 of D is selected, and nothing is debugged.
    fn new() -> Self {
        let (world, hub) = StandIn::new();
        let hub = RefCell::new(hub);
        let destination = tempfile::tempdir().unwrap();
        let generation = Self::generation(&hub, CONTEST);
        let (contest, app) = Self::open(&generation, false);
        let (run_tx, run_rx) = mpsc::channel();
        let mut watch = Self {
            world,
            hub,
            contest,
            generation,
            app,
            keys: HeldKeys::default(),
            now: Instant::now(),
            run_tx,
            run_rx,
            dialogs: Dialogs::new(destination.path()),
            destination,
            layout: detail_layout::DetailLayout::default(),
            drag: DetailScrollbarDragState::default(),
            info: view::RenderInfo::default(),
            size: (78, 24),
            mouse: MouseMode::Cells,
        };
        watch.write("D.cpp", BUILT);
        watch.select(D, "D.cpp", 2);
        watch
    }

    /// Only the debugger reads it.
    fn write(&self, source: &str, content: &str) {
        self.world
            .write(self.destination.path().join(source), content);
    }

    /// The watcher notices that `source` may have changed.
    fn saved(&self, source: &str) {
        let name = SourceName::fixture(&["A", "B", "C", "D", "E"], source);
        (self.hub.borrow().debugged_source()).changed(CONTEST, &name);
    }

    /// `content` is saved, and there is time to look at it.
    fn save(&mut self, source: &str, content: &str) {
        self.write(source, content);
        self.saved(source);
        self.settle();
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.now += Duration::from_millis(100);
            self.turn();
        }
    }

    /// The same in a Cross-Contest Watch.
    fn cross_contest() -> Self {
        let mut watch = Self::new();
        watch.app.saved_view_enabled = true;
        watch
    }

    fn generation(hub: &RefCell<DebugHub>, id: &str) -> RunGeneration {
        let generation = RunGeneration::new(id);
        hub.borrow().generations().registered(generation.scope());
        generation
    }

    /// With `more`, D has a saved Stress case and a User Input as well.
    fn open(generation: &RunGeneration, more: bool) -> (Contest, WatchApp) {
        let contest = contest(generation.scope().contest_id());
        let app = WatchApp::new_with_run_generation(
            &contest,
            generation.clone(),
            vec![3; 5],
            (0..5)
                .map(|problem| {
                    (more && problem == D).then(|| crate::model::Sample {
                        input: "stress input".into(),
                        output: "stress output".into(),
                    })
                })
                .collect(),
            (0..5)
                .map(|problem| {
                    let input = app::PersistedUserInputState {
                        id: 1,
                        content: "user input".into(),
                    };
                    app::UserInputState::loaded(if more && problem == D {
                        vec![input]
                    } else {
                        Vec::new()
                    })
                })
                .collect(),
        )
        .unwrap();
        (contest, app)
    }

    /// The view of `id` takes the place of this one, as after a switch or a Refresh.
    fn reopen(&mut self, id: &str) {
        self.generation = Self::generation(&self.hub, id);
        (self.contest, self.app) = Self::open(&self.generation, false);
    }

    /// As after a switch to another contest and back, which keeps the runs.
    fn come_back(&mut self, more: bool) {
        (self.contest, self.app) = Self::open(&self.generation, more);
    }

    fn select(&mut self, problem: usize, source: &str, sample: usize) {
        let labels = ["A", "B", "C", "D", "E"];
        let name = SourceName::fixture(&labels, source);
        let path = self.destination.path().join(source);
        let source = SourceState::new(path, name).unwrap();
        self.app.source_opened(problem, source);
        self.look();
        self.app.select_sample(sample);
    }

    /// `D #2` is debugged, and its program runs.
    fn debugging() -> Self {
        let mut watch = Self::new();
        watch.press(char('D'));
        watch.turn();
        watch.assert_state("running abc400/D.cpp#2");
        watch.runs();
        watch
    }

    /// The program of `D #2` ended, and its result is there.
    fn result() -> Self {
        let mut watch = Self::debugging();
        watch.last().complete(EndKind::Finished);
        watch.turn();
        watch.assert_state("result abc400/D.cpp#2: Finished");
        watch
    }

    /// `D #2` ends for `E #1`, which is selected.
    fn next() -> Self {
        let mut watch = Self::debugging();
        watch.select(E, "E.cpp", 1);
        watch.press(char('D'));
        watch.turn();
        watch.assert_state("ending abc400/D.cpp#2 then abc400/E.cpp#1");
        watch
    }

    /// `D #2` is being ended, and nothing follows it.
    fn stopping() -> Self {
        let mut watch = Self::debugging();
        watch.press(KeyCode::Escape);
        watch.turn();
        watch.assert_state("ending abc400/D.cpp#2");
        watch
    }

    fn last(&self) -> Rc<StandInSession> {
        self.world.last()
    }

    /// The program of the last session starts.
    fn runs(&mut self) {
        let session = self.last();
        session.publish(BUILT);
        session.add(Event::Claimed);
        session.add(Event::Launching { generation: FIRST });
        session.add(Event::Started {
            generation: FIRST,
            pid: 1,
        });
        self.turn();
    }

    /// The session that atc wants to end is over.
    fn ended(&mut self) {
        self.last().complete(EndKind::EndedByCaller);
        self.turn();
    }

    /// One turn of the loop without input, and what comes before the next drawing.
    fn turn(&mut self) {
        poll_at(&self.hub, self.now);
        self.look();
    }

    fn look(&mut self) -> bool {
        super::super::show_debugging(
            &mut self.app,
            &self.hub.borrow(),
            self.destination.path(),
            &self.drag,
            self.dialogs.has_window(),
            self.now,
        )
    }

    /// A key, long after everything before it.
    fn press(&mut self, code: KeyCode) -> bool {
        self.now += GAP;
        self.input([code])
    }

    /// Keys that come together. As in the loop, only one that changes the details is followed by a
    /// drawing.
    fn input(&mut self, codes: impl IntoIterator<Item = KeyCode>) -> bool {
        self.events(
            codes
                .into_iter()
                .map(|code| TerminalEvent::Key(key(code, KeyEventKind::Press))),
        )
    }

    fn events(&mut self, events: impl IntoIterator<Item = TerminalEvent>) -> bool {
        self.handle(events, true)
    }

    /// Keys of which the screen shows nothing before the last one.
    fn undrawn(&mut self, codes: impl IntoIterator<Item = KeyCode>) {
        let press = |code| TerminalEvent::Key(key(code, KeyEventKind::Press));
        self.handle(codes.into_iter().map(press), false);
    }

    fn handle(&mut self, events: impl IntoIterator<Item = TerminalEvent>, draws: bool) -> bool {
        let mut events = events.into_iter().collect::<VecDeque<_>>();
        let mut changed = false;
        while !events.is_empty() {
            let Dialogs {
                palette,
                refresh,
                source,
                submit,
                submissions,
                templates,
                switch,
                editor,
                creator,
            } = &mut self.dialogs;
            changed |= super::super::handle_terminal_events_with_mouse_mode(
                &mut self.app,
                &mut self.layout,
                &mut self.drag,
                &self.info,
                &mut events,
                self.mouse,
                FrontendInputContext {
                    terminal: TerminalInputContext::new(
                        &self.run_tx,
                        Some(self.destination.path()),
                        None,
                    ),
                    contest_switch: Some(switch),
                    contest_refresh: Some(refresh),
                    return_home_requested: None,
                    command_palette: Some(palette),
                    open_source: Some(OpenSourceInputContext {
                        controller: source,
                        creator,
                    }),
                    submit: Some(SubmitInputContext {
                        controller: submit,
                        hub: submissions,
                    }),
                    editor_targets: Some(templates),
                    editor: Some(EditorInputContext {
                        host: editor,
                        discard_input_batch: false,
                    }),
                    debug: Some(DebugInput {
                        hub: &self.hub,
                        keys: &mut self.keys,
                        contest: &self.contest,
                        destination: self.destination.path(),
                        runner: &crate::config::RunnerConfig::default(),
                        now: self.now,
                    }),
                },
            )
            .unwrap();
            if draws && !events.is_empty() {
                self.look();
                // The place of the variables is known from the drawing alone.
                if self.world.has_values.get() {
                    self.screen(self.size.0, self.size.1);
                }
            }
        }
        changed
    }

    #[track_caller]
    fn assert_after_turn(&mut self, state: &str) {
        self.turn();
        self.assert_state(state);
    }

    #[track_caller]
    fn assert_state(&self, state: &str) {
        assert_eq!(self.hub.borrow().describe(), state);
    }

    /// The normal tests that were asked for since the last look, by their problems.
    fn tests(&self) -> Vec<String> {
        received_runs(&self.run_rx)
            .into_iter()
            .map(|run| run.source.file_name().to_owned())
            .collect()
    }

    fn screen(&mut self, width: u16, height: u16) -> Vec<String> {
        self.look();
        self.size = (width, height);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                self.info = view::render(frame, &self.app, &mut self.layout);
            })
            .unwrap();
        super::super::values_drawn(&mut self.app, &self.info);
        (self.app).read_debug_values(&self.hub.borrow(), self.now);
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    /// The details beside the samples, as they are drawn.
    fn pane(&mut self, width: u16, height: u16) -> Vec<String> {
        let screen = self.screen(width, height);
        let area = self.info.detail_area;
        screen[usize::from(area.y)..usize::from(area.bottom())]
            .iter()
            .map(|line| {
                let cells = line.chars().skip(area.x.into()).take(area.width.into());
                cells.collect::<String>().trim_end().to_owned()
            })
            .collect()
    }

    fn top(&mut self, width: u16) -> String {
        self.screen(width, 12).remove(0)
    }

    fn footer(&mut self, width: u16) -> String {
        let line = self.screen(width, 12).remove(10);
        line.trim_matches(['│', ' ']).to_owned()
    }

    /// The keys at the right of the bottom line, as they are drawn in `width` columns.
    fn keys_in(&mut self, width: u16) -> String {
        let size = self.size;
        let footer = self.footer(width);
        self.size = size;
        let starts = ["Tab Switch", "Esc "].map(|key| footer.find(key));
        let start = starts.into_iter().flatten().min();
        start.map_or(String::new(), |start| footer[start..].to_owned())
    }

    /// The lines of the samples, without the frame.
    fn samples(&mut self) -> Vec<String> {
        if !self.app.side_pane_enabled() {
            self.app.toggle_side_pane();
        }
        let lines = self.screen(78, 20);
        (lines[5..8].iter())
            .map(|line| line.chars().skip(1).take(8).collect())
            .collect()
    }
}

/// [`poll_debug`] at a time that the test decides.
fn poll_at(hub: &RefCell<DebugHub>, now: Instant) {
    hub.borrow_mut().poll(now);
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.world.finish();
    }
}

type State = (&'static str, fn() -> Watch);

/// What `D #2` can be. The first four are the target.
const STATES: [State; 6] = [
    ("debugging", Watch::debugging),
    ("finishing", || {
        let mut watch = Watch::debugging();
        watch.last().reclaim();
        watch.turn();
        watch.assert_state("reclaiming abc400/D.cpp#2");
        watch
    }),
    ("result", Watch::result),
    ("next", || {
        let mut watch = Watch::next();
        watch.select(D, "D.cpp", 2);
        watch.press(char('D'));
        watch.turn();
        watch.assert_state("ending abc400/D.cpp#2 then abc400/D.cpp#2");
        watch
    }),
    ("stopping", Watch::stopping),
    ("stopping for another", || {
        let mut watch = Watch::next();
        watch.select(D, "D.cpp", 2);
        watch
    }),
];

/// The tables of the plan: each key on what is or was debugged, whichever tab is shown.
#[test]
fn the_keys_do_on_the_target_what_its_state_asks_for() {
    const NEXT: &str = "ending abc400/D.cpp#2 then abc400/D.cpp#2";
    const ENDING: &str = "ending abc400/D.cpp#2";
    const FOR_ANOTHER: &str = "ending abc400/D.cpp#2 then abc400/E.cpp#1";
    // The keys, and what follows in each state if something does.
    let rows: [(KeyCode, Option<[&str; 6]>); 4] = [
        // From the build on, whatever is in the source.
        (
            char('D'),
            Some([NEXT, NEXT, "running abc400/D.cpp#2", NEXT, NEXT, NEXT]),
        ),
        (
            KeyCode::Escape,
            Some([ENDING, ENDING, "nothing", ENDING, ENDING, FOR_ANOTHER]),
        ),
        // Always the normal test.
        (char('r'), None),
        (KeyCode::Tab, None),
    ];
    for (code, expected) in rows {
        for (index, (name, state)) in STATES.into_iter().enumerate() {
            for tab in [DetailTab::Debug, DetailTab::Test] {
                let mut watch = state();
                watch.tests();
                watch.app.select_detail_tab(tab);
                let before = watch.hub.borrow().describe();
                watch.press(code);
                for _ in 0..3 {
                    watch.now += Duration::from_millis(100);
                    watch.turn();
                }
                let context = format!("{code:?} while {name} on {tab:?}");
                let expected = expected.map_or(before.as_str(), |expected| expected[index]);
                let state = watch.hub.borrow().describe();
                assert_eq!(state, expected, "{context}");
                let tests: &[&str] = if code == char('r') { &["D.cpp"] } else { &[] };
                assert_eq!(watch.tests(), tests, "{context}");
                let expected = match code {
                    KeyCode::Char('D') => DetailTab::Debug,
                    // The last two are no target any more.
                    KeyCode::Tab if index < 4 => tab.other(),
                    _ => tab,
                };
                assert_eq!(watch.app.detail_tab(), expected, "{context}");
            }
        }
    }
}

#[test]
fn the_keys_leave_the_debugging_alone_beside_its_target() {
    for (source, sample) in [("D.cpp", 1), ("D.2.cpp", 2), ("E.cpp", 2)] {
        for state in [Watch::debugging, Watch::result] {
            let mut watch = state();
            let before = watch.hub.borrow().describe();
            let problem = if source == "E.cpp" { E } else { D };
            watch.select(problem, source, sample);
            watch.press(KeyCode::Escape);
            watch.turn();
            watch.assert_state(&before);
            assert_eq!(watch.tests(), <[&str; 0]>::default());
            watch.press(char('r'));
            watch.input([char('r')]);
            watch.press(KeyCode::Tab);
            watch.assert_state(&before);
            assert_eq!(watch.tests(), [source, source]);
            assert_eq!(watch.app.detail_tab(), DetailTab::Debug);

            // Another sample takes the place of what is debugged, after its end.
            watch.press(char('D'));
            watch.turn();
            let started = watch.world.started();
            if before.starts_with("running") {
                watch.assert_state(&format!(
                    "ending abc400/D.cpp#2 then abc400/{source}#{sample}"
                ));
                assert_eq!((started, watch.last().ends.get()), (1, 1));
                watch.ended();
            }
            watch.assert_state(&format!("running abc400/{source}#{sample}"));
            assert_eq!(watch.world.started(), 2);
        }
    }
}

/// D asks for exactly what `atc debugger start` would: the source and the sample that are selected.
#[test]
fn a_start_takes_the_selection_as_it_is() {
    for new in [Watch::new, Watch::cross_contest] {
        let mut watch = new();
        assert!(watch.press(char('D')));
        watch.turn();
        let request = &watch.last().request;
        assert_eq!(request.target.contest_directory, watch.destination.path());
        assert_eq!(request.target.contest_id, CONTEST);
        assert_eq!(request.target.labels, ["A", "B", "C", "D", "E"]);
        assert_eq!(request.target.problem, watch.contest.problems[D]);
        assert_eq!(request.target.source.file_name(), "D.cpp");
        assert_eq!(request.sample.get(), 2);
        assert_eq!(watch.app.debug_notice, None);
        // It is no normal test, and changes nothing of one.
        assert_eq!(watch.tests(), <[&str; 0]>::default());
        assert!(!watch.app.debug_enabled());
    }
    let mut watch = Watch::new();
    watch.select(D, "D.2.cpp", 3);
    watch.press(char('D'));
    watch.turn();
    watch.assert_state("running abc400/D.2.cpp#3");
}

/// Keys of one batch can come without a drawing between them.
#[test]
fn keys_that_come_together_see_what_the_ones_before_them_did() {
    use DetailTab::{Debug, Test};
    use KeyCode::{Escape, Tab};
    let (start, test) = (char('D'), char('r'));
    const RUNNING: &str = "running abc400/D.cpp#2";
    const ENDING: &str = "ending abc400/D.cpp#2";
    const NEXT: &str = "ending abc400/D.cpp#2 then abc400/D.cpp#2";
    // The state before, the keys, the state after them, and the tab that is shown and that would be.
    type Row = (fn() -> Watch, Vec<KeyCode>, &'static str, bool, DetailTab);
    let rows: [Row; 13] = [
        (Watch::new, vec![start, Tab], RUNNING, true, Test),
        (Watch::new, vec![start, Tab, Tab], RUNNING, true, Debug),
        (Watch::new, vec![start, Escape], "nothing", false, Debug),
        (Watch::new, vec![start, test], RUNNING, true, Debug),
        // There was another key between the two, so the second one counts.
        (Watch::new, vec![start, Tab, start], RUNNING, true, Debug),
        (Watch::new, vec![Tab, start], RUNNING, true, Debug),
        (Watch::debugging, vec![Escape, Tab], ENDING, false, Debug),
        (Watch::debugging, vec![Escape, test], ENDING, false, Debug),
        (Watch::debugging, vec![Tab, start], NEXT, true, Debug),
        (Watch::debugging, vec![start, Tab], NEXT, true, Test),
        (Watch::debugging, vec![start, Escape], ENDING, false, Debug),
        (Watch::result, vec![Escape, Tab], "nothing", false, Debug),
        (Watch::result, vec![Tab, start], RUNNING, true, Debug),
    ];
    for (state, keys, after, shown, tab) in rows {
        for draws in [false, true] {
            let mut watch = state();
            let started = watch.world.started();
            watch.now += GAP;
            if draws {
                watch.input(keys.clone());
            } else {
                watch.undrawn(keys.clone());
            }
            // Nothing starts before all of them.
            assert_eq!(watch.world.started(), started, "{keys:?}");
            watch.assert_after_turn(after);
            assert_eq!(watch.app.shown_tab(), shown.then_some(tab), "{keys:?}");
            assert_eq!(watch.app.detail_tab(), tab, "{keys:?}");
            let tests: &[&str] = if keys.contains(&test) {
                &["D.cpp"]
            } else {
                &[]
            };
            assert_eq!(watch.tests(), tests, "{keys:?}");
            assert!(watch.world.started() <= started + 1);
        }
    }
}

#[test]
fn what_cannot_be_debugged_is_refused_with_the_reason() {
    type Prepare = fn(&mut Watch);
    let cases: [(Prepare, &str); 8] = [
        (|watch| watch.select(D, "D.py", 1), "only C++ is supported"),
        (
            |watch| {
                watch.app.select_problem(0);
            },
            "no source file is selected yet",
        ),
        (
            |watch| {
                watch.app.next_case();
                watch.app.next_case();
            },
            "a Stress case cannot be debugged",
        ),
        (
            |watch| {
                watch.app.previous_case();
                watch.app.previous_case();
            },
            "a User Input cannot be debugged",
        ),
        (
            |watch| {
                let problem = watch.app.selected_problem().unwrap();
                watch.app.queue_stress(problem, 1).unwrap();
            },
            "select a sample first",
        ),
        (
            |watch| {
                watch.app.saved_view_enabled = true;
                watch.select(D, "D.2.cpp", 2);
            },
            "Cross-Contest Watch debugs only the main source of a problem",
        ),
        (
            |watch| {
                (watch.contest, watch.generation, watch.app) = (
                    contest(CONTEST),
                    RunGeneration::new(CONTEST),
                    app_with_problems(&[]),
                );
            },
            "no selected problem",
        ),
        (
            |watch| {
                let generations = watch.hub.borrow().generations();
                generations.retired(watch.generation.scope());
            },
            "the contest was closed or reloaded",
        ),
    ];
    for (prepare, reason) in cases {
        for debugged in [false, true] {
            let mut watch = Watch::new();
            watch.come_back(true);
            if debugged {
                watch.select(E, "E.cpp", 1);
                watch.press(char('D'));
                watch.turn();
            }
            watch.select(D, "D.cpp", 2);
            let before = watch.hub.borrow().describe();
            prepare(&mut watch);
            let notice = format!("Cannot debug: {reason}");
            assert!(watch.press(char('D')));
            assert_eq!(watch.app.debug_notice.as_deref(), Some(&*notice));
            assert_eq!(watch.footer(100), notice);
            // Nothing was started in its place, and what is debugged goes on.
            watch.assert_state(&before);
            assert_eq!(watch.world.start_requests.get(), usize::from(debugged));

            // It stays until the next key.
            watch.turn();
            assert_eq!(watch.footer(100), notice);
            watch.press(char('x'));
            assert_eq!(watch.app.debug_notice, None);
        }
    }
}

/// On a system without a debugger that is the reason for everything.
#[test]
fn without_a_debugger_the_system_is_the_reason() {
    let mut watch = Watch::new();
    for source in ["D.cpp", "D.py"] {
        watch.select(D, source, 1);
        assert_eq!(
            debug_keys::selected_sample_on(&watch.app, Some("not here")),
            Err("not here")
        );
    }
    watch.select(D, "D.cpp", 2);
    assert_eq!(debug_keys::selected_sample_on(&watch.app, None), Ok(1));
}

/// How long a held key waits before it repeats depends on the settings of the system.
#[test]
fn a_key_that_is_held_down_acts_once() {
    let ms = Duration::from_millis;
    let cases: [(KeyCode, State); 4] = [
        (char('D'), ("nothing yet", Watch::new)),
        (char('D'), ("debugging", Watch::debugging)),
        (char('D'), ("result", Watch::result)),
        (KeyCode::Escape, ("result", Watch::result)),
    ];
    for (code, (name, state)) in cases {
        let mut watch = state();
        assert!(watch.press(code), "{name}");
        watch.turn();
        let after = watch.hub.borrow().describe();
        for _ in 0..100 {
            watch.now += ms(33);
            assert!(!watch.input([code]), "{code:?}");
        }
        watch.assert_after_turn(&after);
        assert_eq!(watch.tests(), <[&str; 0]>::default());
    }

    // The limit itself counts as a new press, and an ignored key begins the time anew.
    let restarts = |gaps: &[u64]| {
        let mut watch = Watch::new();
        watch.press(char('D'));
        watch.turn();
        gaps.iter()
            .filter(|gap| {
                watch.now += ms(**gap);
                watch.input([char('D')])
            })
            .count()
    };
    assert_eq!(restarts(&[1199]), 0);
    assert_eq!(restarts(&[1200]), 1);
    assert_eq!(restarts(&[700, 700, 700]), 0);
    // A repeat that begins before the limit is never a new press.
    assert_eq!(restarts(&[1000, 33, 33, 33]), 0);
    // One that begins later is one, once: a known limit.
    assert_eq!(restarts(&[1250, 33, 33, 33]), 1);

    // Another key or a click between them tells that it was released.
    for between in [
        TerminalEvent::Key(key(char('x'), KeyEventKind::Press)),
        TerminalEvent::Pointer(pointer(PointerKind::Down(MouseButton::Left), 0, 0)),
    ] {
        let mut watch = Watch::debugging();
        watch.press(char('D'));
        watch.events([between]);
        assert!(watch.input([char('D')]));
    }
    // That holds for the tabs as well, which can be switched as often as the key comes.
    let mut watch = Watch::debugging();
    for tab in [DetailTab::Test, DetailTab::Debug, DetailTab::Test] {
        assert!(watch.input([KeyCode::Tab]));
        assert_eq!(watch.app.detail_tab(), tab);
    }
    let mut watch = Watch::debugging();
    watch.press(char('D'));
    let moved = TerminalEvent::Pointer(pointer(PointerKind::Move, 0, 0));
    watch.events([moved]);
    assert!(!watch.input([char('D')]));

    // A terminal that tells a repeat as such.
    let mut watch = Watch::debugging();
    watch.now += GAP;
    let repeat = TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Repeat));
    watch.events([repeat]);
    watch.assert_after_turn("running abc400/D.cpp#2");
}

/// A known limit: the Esc that closed something and is held down is pressed again, once, where the
/// repeats begin after 0.7 seconds or later.
#[test]
fn a_repeat_that_begins_late_counts_as_one_more_press() {
    for (first, state) in [
        (699, "running abc400/D.cpp#2"),
        (700, "ending abc400/D.cpp#2"),
    ] {
        let mut watch = Watch::debugging();
        watch.app.show_shortcut_help();
        watch.press(KeyCode::Escape);
        assert!(!watch.app.shortcut_help_visible());
        for gap in [first, 33, 33, 33] {
            watch.now += Duration::from_millis(gap);
            watch.input([KeyCode::Escape]);
        }
        watch.assert_after_turn(state);
        assert_eq!(watch.last().ends.get(), usize::from(first == 700));
    }
}

#[test]
fn a_reason_stays_while_the_refused_key_is_held_down() {
    let mut watch = Watch::new();
    watch.select(D, "D.py", 1);
    watch.press(char('D'));
    for _ in 0..50 {
        watch.now += Duration::from_millis(33);
        watch.input([char('D')]);
        assert!(watch.app.debug_notice.is_some());
    }
    watch.input([char('d')]);
    assert_eq!(watch.app.debug_notice, None);
}

/// Whatever takes a key first, the debugging gets nothing of it, also when the key is held down.
#[test]
fn keys_for_something_else_do_nothing_to_the_debugging() {
    type Open = fn(&mut Watch);
    let cases: [(&str, Open); 9] = [
        ("palette", |watch| watch.dialogs.palette.open()),
        ("source", |watch| {
            assert!(watch.dialogs.source.open(&watch.app));
        }),
        ("submit", |watch| {
            assert!(
                watch
                    .dialogs
                    .submit
                    .open(&watch.app, &watch.dialogs.submissions)
            );
        }),
        ("template", |watch| {
            assert!(watch.dialogs.templates.open_template(&watch.app));
        }),
        ("refresh", |watch| {
            watch.dialogs.refresh.modal = Some(RefreshContestModal {
                contest_id: CONTEST.into(),
                state: RefreshContestModalState::Failed,
                error: Some("failed".into()),
                progress: Vec::new(),
            });
        }),
        ("switch", |watch| assert!(watch.dialogs.switch.open())),
        ("editor", |watch| {
            assert!(watch.app.begin_new_user_input().unwrap());
        }),
        ("editor of what is there", |watch| {
            while !matches!(
                watch.app.case_selection(),
                Some(CaseSelection::UserInput(_))
            ) {
                watch.app.next_case();
            }
            watch.app.begin_selected_user_input_edit().unwrap();
        }),
        ("help", |watch| watch.app.show_shortcut_help()),
    ];
    for (name, open) in cases {
        for state in [Watch::debugging, Watch::result] {
            for code in [char('D'), char('r'), KeyCode::Escape, KeyCode::Tab] {
                // Behind the list of the shortcuts, the others act like every other key.
                if name == "help" && code != KeyCode::Escape {
                    continue;
                }
                let mut watch = state();
                fs::write(watch.destination.path().join("D.cpp"), "").unwrap();
                if name == "editor of what is there" {
                    watch.come_back(true);
                    watch.select(D, "D.cpp", 2);
                }
                let before = watch.hub.borrow().describe();
                open(&mut watch);
                watch.press(code);
                // It is still held down, whatever is there now.
                for _ in 0..50 {
                    watch.now += Duration::from_millis(33);
                    watch.input([code]);
                }
                watch.turn();
                watch.assert_state(&before);
                assert_eq!(watch.tests(), <[&str; 0]>::default(), "{name}");
                assert_eq!(watch.app.debug_notice, None, "{name}");
                assert_eq!(watch.last().ends.get(), 0, "{name}");
                assert_eq!(watch.app.detail_tab(), DetailTab::Debug, "{name}");
            }
        }
    }
    let mut watch = Watch::debugging();
    watch.press(char('?'));
    watch.press(KeyCode::Tab);
    assert!(!watch.app.shortcut_help_visible());
    assert_eq!(watch.app.detail_tab(), DetailTab::Test);
}

#[test]
fn a_key_that_withdraws_a_deletion_does_nothing_else() {
    for code in [char('D'), char('r'), KeyCode::Escape, KeyCode::Tab] {
        let mut watch = Watch::new();
        watch.come_back(true);
        watch.select(D, "D.cpp", 2);
        watch.press(char('D'));
        watch.turn();
        for beside in [false, true] {
            if beside {
                watch.app.previous_case();
            }
            assert!(watch.app.arm_user_input_delete(1));
            assert!(watch.press(code));
            assert_eq!(watch.app.user_input_delete_armed(), None);
            watch.assert_after_turn("running abc400/D.cpp#2");
            assert_eq!(watch.last().ends.get(), 0);
            assert_eq!(watch.app.detail_tab(), DetailTab::Debug);
            // Only `r` is a normal test as ever.
            let tests: &[&str] = if code == char('r') { &["D.cpp"] } else { &[] };
            assert_eq!(watch.tests(), tests);
        }
    }
}

#[test]
fn the_palette_starts_and_stops_whatever_is_selected() {
    let run = |watch: &mut Watch, query: &str| {
        watch.press(char(':'));
        watch.input(query.chars().map(char).chain([KeyCode::Enter]));
        watch.turn();
        !watch.dialogs.palette.is_active()
    };
    let mut watch = Watch::new();
    assert!(!run(&mut watch, "stop deb"), "nothing to stop");
    watch.press(KeyCode::Escape);
    assert!(run(&mut watch, "debug sample"));
    watch.assert_state("running abc400/D.cpp#2");

    // The normal test, as its name says, also on the target.
    assert!(run(&mut watch, "run tests"));
    watch.assert_state("running abc400/D.cpp#2");
    assert_eq!(watch.tests(), ["D.cpp"]);

    watch.app.select_problem(0);
    assert!(!run(&mut watch, "debug sample"), "no source");
    watch.press(KeyCode::Escape);
    assert!(run(&mut watch, "stop deb"));
    watch.assert_state("ending abc400/D.cpp#2");
    watch.ended();

    // Also a result that no view can select any more.
    let mut watch = Watch::result();
    watch.reopen(OTHER_CONTEST);
    assert!(run(&mut watch, "stop deb"));
    watch.assert_state("nothing");

    // The keys before it in the same batch count.
    let mut watch = Watch::new();
    watch.input(
        [char('D'), char(':')]
            .into_iter()
            .chain("stop deb".chars().map(char)),
    );
    watch.input([KeyCode::Enter]);
    watch.turn();
    watch.assert_state("nothing");
}

#[test]
fn the_other_keys_are_what_they_were() {
    let mut watch = Watch::debugging();
    let debug = watch.app.debug_enabled();
    watch.press(char('d'));
    assert_eq!(watch.app.debug_enabled(), !debug);
    assert_eq!(watch.tests(), ["D.cpp"]);
    let pane = watch.app.side_pane_enabled();
    watch.press(char('s'));
    assert_eq!(watch.app.side_pane_enabled(), !pane);
    assert_eq!(
        FrontendAction::from_shortcut(key(char('S'), KeyEventKind::Press)),
        Some(FrontendAction::StartStress)
    );
    watch.assert_after_turn("running abc400/D.cpp#2");
}

/// After the contest was opened again, or another one was shown between.
#[test]
fn the_target_is_the_same_in_another_view() {
    let mut watch = Watch::debugging();
    watch.reopen(OTHER_CONTEST);
    watch.select(D, "D.cpp", 2);
    watch.press(KeyCode::Escape);
    watch.press(char('r'));
    watch.assert_after_turn("running abc400/D.cpp#2");
    assert_eq!(watch.tests(), ["D.cpp"]);

    // A new generation of the same contest.
    watch.reopen(CONTEST);
    watch.select(D, "D.cpp", 2);
    watch.press(char('r'));
    watch.assert_after_turn("running abc400/D.cpp#2");
    assert_eq!(watch.tests(), ["D.cpp"]);
    watch.press(char('D'));
    watch.assert_after_turn("ending abc400/D.cpp#2 then abc400/D.cpp#2");
    watch.ended();
    assert_eq!(watch.world.started(), 2);
    watch.press(KeyCode::Escape);
    watch.assert_after_turn("ending abc400/D.cpp#2");
}

/// The normal tests of D: accepted, wrong, accepted.
fn with_tests(watch: &mut Watch) {
    let ms = Duration::from_millis;
    let request = watch.app.queue_run(D).unwrap();
    assert!(watch.app.run_started(D, request.run_id));
    for event in [
        TestEvent::TestRunStarted { total_cases: 3 },
        TestEvent::TestCaseAccepted {
            number: 1,
            elapsed: ms(3),
        },
        TestEvent::TestCaseWrongAnswer {
            number: 2,
            elapsed: ms(4),
        },
        TestEvent::TestCaseAccepted {
            number: 3,
            elapsed: ms(3),
        },
        TestEvent::TestRunFinished {
            accepted: 2,
            total_cases: 3,
        },
    ] {
        watch.app.run_event(D, request.run_id, event);
    }
    watch.app.run_completed(D, request.run_id);
    if watch.app.case_selection() != Some(CaseSelection::Test(1)) {
        watch.app.previous_case();
        watch.app.next_case();
    }
}

/// D is debugged, and what happens then is what the test adds.
fn preparing() -> Watch {
    let mut watch = Watch::new();
    watch.press(char('D'));
    watch.turn();
    watch
}

fn title(watch: &mut Watch, width: u16) -> String {
    let line = watch.top(width);
    line.trim_matches(['┌', '┐', '─', ' ']).to_owned()
}

#[test]
fn the_top_line_tells_every_state_apart() {
    const LEFT: &str = "abc400 │ D.cpp │ C++ │ DEBUG OFF │ ";
    let mut seen = Vec::new();
    let mut check = |watch: &mut Watch, state: &str| {
        let line = title(watch, 110);
        assert_eq!(line.strip_prefix(LEFT), Some(&*format!("Idle │ {state}")));
        assert!(!seen.contains(&line), "{line}");
        seen.push(line);
    };

    let mut watch = preparing();
    check(&mut watch, "▶ Checking D #2");
    for (event, state) in [
        (
            Event::Preparing(PrepareStep::WaitingForEarlier),
            "▶ Waiting for an earlier session D #2",
        ),
        (Event::Preparing(PrepareStep::Building), "▶ Building D #2"),
    ] {
        watch.last().add(event);
        watch.turn();
        check(&mut watch, state);
    }
    watch.last().publish(BUILT);
    watch.turn();
    check(&mut watch, "▶ Waiting for VS Code D #2");
    watch.last().add(Event::Claimed);
    watch.turn();
    check(&mut watch, "▶ Starting D #2");
    watch.runs();
    check(&mut watch, "▶ Debugging D #2");
    // The editor restarts it.
    for event in [
        Event::Expired { generation: FIRST },
        Event::Launching { generation: SECOND },
        Event::Started {
            generation: SECOND,
            pid: 2,
        },
    ] {
        watch.last().add(event);
        watch.turn();
        assert!(title(&mut watch, 110).ends_with("│ ▶ Debugging D #2"));
    }
    watch.last().reclaim();
    watch.turn();
    check(&mut watch, "▶ Finishing D #2");

    for (kind, state) in [
        (EndKind::Finished, "▶ Exited D #2"),
        (
            EndKind::RuntimeError { exit_code: 3 },
            "▶ Runtime Error D #2",
        ),
        (EndKind::StartFailed, "▶ Debug failed D #2"),
        (EndKind::Unidentified, "▶ Ended D #2"),
    ] {
        let mut watch = Watch::debugging();
        watch.last().complete(kind);
        watch.turn();
        check(&mut watch, state);
        watch.press(KeyCode::Escape);
        assert_eq!(title(&mut watch, 110), format!("{LEFT}Idle"));
    }
    let mut watch = Watch::new();
    *watch.world.start_error.borrow_mut() = Some("no".into());
    watch.press(char('D'));
    watch.turn();
    assert!(title(&mut watch, 110).ends_with("│ ▶ Debug failed D #2"));

    check(&mut Watch::stopping(), "Stopping D #2");
    let mut watch = Watch::stopping();
    watch.press(char('D'));
    check(&mut watch, "Stopping D #2 │ ▶ Next D #2");
    let mut watch = Watch::next();
    watch.app.select_problem(D);
    check(&mut watch, "Stopping D #2 │ ▶ Next E #1");

    // The contest is loaded again.
    let mut watch = Watch::debugging();
    let scope = watch.generation.scope();
    watch.hub.borrow().generations().retired(scope);
    watch.turn();
    watch.ended();
    check(&mut watch, "▶ Debug ended D #2");
}

/// What is debugged is seen from everywhere, by a name that says where it is.
#[test]
fn the_top_line_names_what_is_debugged_from_elsewhere() {
    let mut watch = Watch::debugging();
    watch.select(E, "E.cpp", 1);
    assert!(title(&mut watch, 78).ends_with("│ ▶ Debugging D #2"));
    watch.app.select_problem(0);
    assert!(title(&mut watch, 78).ends_with("│ ▶ Debugging D #2"));
    watch.reopen(OTHER_CONTEST);
    assert!(title(&mut watch, 78).ends_with("│ ▶ Debugging abc400 D #2"));

    let mut watch = Watch::new();
    watch.select(D, "D.2.cpp", 2);
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    assert!(title(&mut watch, 78).ends_with("│ ▶ Debugging D.2.cpp #2"));
}

#[test]
fn a_narrow_top_line_keeps_what_is_debugged() {
    let mut watch = Watch::debugging();
    with_tests(&mut watch);
    assert_eq!(
        title(&mut watch, 78),
        "abc400 │ D.cpp │ C++ │ DEBUG OFF │ 2/3 AC │ ▶ Debugging D #2"
    );
    assert_eq!(watch.top(40), "┌ abc400 │ D.cpp │… │ ▶ Debugging D #2 ┐");
    assert_eq!(watch.top(24), "┌ ▶ Debugging D #2 ────┐");
    assert_eq!(watch.top(20), "┌ ▶ Debugging D #2 ┐");
    assert_eq!(watch.top(17), "┌ ▶ Debugging D…┐");
    for width in 15..120 {
        assert!(watch.top(width).contains("▶ Debugging"), "{width}");
    }

    let mut watch = Watch::next();
    assert_eq!(
        title(&mut watch, 78),
        "abc400 │ E.cpp │ C++ │ DEBUG OFF │ Idle │ Stopping D #2 │ ▶ Next E #1"
    );
    assert_eq!(watch.top(31), "┌ Stopping D #2 │ ▶ Next E #1 ┐");
    assert_eq!(watch.top(27), "┌ Stopping │ ▶ Next E #1 ─┐");
    for width in 24..120 {
        let line = watch.top(width);
        assert!(
            line.contains("Stopping") && line.contains("▶ Next E"),
            "{width}: {line}"
        );
    }
}

/// The mark is at what Esc and Tab act on now, and changes nothing else of the list.
#[test]
fn the_mark_is_at_the_target_and_the_verdicts_stay() {
    let plain = {
        let mut watch = Watch::new();
        with_tests(&mut watch);
        watch.samples()
    };
    assert_eq!(plain, ["   1  AC", ">  2  WA", "   3  AC"]);
    let marked = ["   1  AC", ">▶ 2  WA", "   3  AC"];
    for (name, state) in STATES {
        let mut watch = state();
        with_tests(&mut watch);
        let marked = if name.starts_with("stopping") {
            &plain[..]
        } else {
            &marked.map(String::from)
        };
        assert_eq!(watch.samples(), marked, "{name}");
        if !name.starts_with("stopping") {
            watch.app.next_case();
            assert_eq!(
                watch.samples(),
                ["   1  AC", " ▶ 2  WA", ">  3  AC"],
                "{name}"
            );
        }
        // Another source has the same numbers.
        watch.select(D, "D.2.cpp", 2);
        assert!(!watch.samples().concat().contains('▶'), "{name}");
    }
    // What comes next has it, not what is ending.
    let mut watch = Watch::next();
    assert_eq!(watch.samples()[0], ">▶ 1  · ");
    watch.app.select_problem(D);
    assert!(!watch.samples().concat().contains('▶'));
}

/// The normal test of what is debugged runs at once, and is shown as every other one.
#[test]
fn a_test_during_debugging_is_shown_as_usual() {
    for (name, state) in STATES {
        let mut watch = state();
        watch.app.previous_case();
        watch.press(char('r'));
        assert_eq!(watch.tests(), ["D.cpp"], "{name}");
        let line = title(&mut watch, 110);
        assert!(line.contains("│ DEBUG OFF │ Queued │ "), "{name}: {line}");
        let screen = watch.screen(78, 24).concat();
        assert!(!screen.contains("until debugging ends"), "{name}: {screen}");
        assert!(!screen.contains("(debugging)"), "{name}: {screen}");
    }
}

/// The line at the bottom: the help, why nothing started, what may be left, and then the rest.
#[test]
fn the_bottom_line_shows_the_most_urgent_thing() {
    const WARNING: &str = "An earlier debugged program may still be running. Tests still work.";
    let mut watch = Watch::debugging();
    let usual = watch.footer(100);
    watch.last().complete_with(
        EndKind::Finished,
        Reclaim::Unconfirmed {
            directory: None,
            detail: "left".into(),
        },
    );
    watch.turn();
    // All of it, and the keys have the rest.
    let footer = watch.footer(100);
    let keys = footer.strip_prefix(WARNING).unwrap().trim_start();
    assert_eq!(keys, "Tab Switch   Esc Close");
    // It outlives the result.
    watch.press(KeyCode::Escape);
    watch.assert_after_turn("nothing");
    assert_eq!(watch.footer(100), WARNING);

    watch.select(D, "D.py", 1);
    watch.press(char('D'));
    assert_eq!(watch.footer(100), "Cannot debug: only C++ is supported");
    watch.press(char('?'));
    assert!(watch.footer(120).contains("d debug"));
    watch.press(KeyCode::Escape);
    assert_eq!(watch.footer(100), WARNING);
    assert_ne!(usual, WARNING);
}

#[test]
fn the_help_tells_what_the_keys_do_here() {
    let help = |watch: &mut Watch, width| {
        watch.look();
        watch.app.show_shortcut_help();
        let line = watch.footer(width);
        watch.app.dismiss_shortcut_help();
        line
    };
    let plain = help(&mut Watch::new(), 120);
    assert!(
        plain.contains("r rerun") && plain.contains("d debug   D debugger"),
        "{plain}"
    );
    let mut watch = Watch::debugging();
    let target = help(&mut watch, 60);
    let keys = ": commands   Tab switch   D re-debug   Esc stop";
    assert!(target.starts_with(keys), "{target}");
    let target = help(&mut watch, 130);
    assert!(target.contains("r rerun"), "{target}");
    assert!(!target.contains("D debugger"), "{target}");
    watch.app.next_case();
    assert_eq!(help(&mut watch, 120), plain);
    assert!(help(&mut Watch::result(), 60).contains("D re-debug   Esc close"));
    assert_eq!(help(&mut Watch::stopping(), 120), plain);
}

/// Everything that is not debugged looks as before.
#[test]
fn without_debugging_nothing_on_the_screen_changes() {
    let mut watch = Watch::new();
    with_tests(&mut watch);
    let before = watch.screen(78, 24);
    assert!(!before.concat().contains('▶'));
    assert!(!watch.look());
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    assert_ne!(watch.screen(78, 24), before);
    watch.press(KeyCode::Escape);
    watch.ended();
    assert_eq!(watch.screen(78, 24), before);
}
