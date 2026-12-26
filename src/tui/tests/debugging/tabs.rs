//! The tabs of the sample that is debugged: when they are there, what they tell, and what each of
//! them keeps.

use super::*;
use crate::debugger::Stream;
use crate::tui::detail::{DetailDocument, DetailSectionKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

const RUNNING: &str = "running abc400/D.cpp#2";

impl Watch {
    #[track_caller]
    pub(super) fn assert_tab(&mut self, tab: Option<DetailTab>) {
        self.look();
        assert_eq!(self.app.shown_tab(), tab);
    }

    pub(super) fn click(&mut self, x: u16, y: u16) -> bool {
        self.pointer(PointerKind::Down(MouseButton::Left), x, y)
    }

    pub(super) fn pointer(&mut self, kind: PointerKind, x: u16, y: u16) -> bool {
        self.events([TerminalEvent::Pointer(pointer(kind, x, y))])
    }

    /// Where `tab` was drawn last.
    #[track_caller]
    pub(super) fn place(&self, tab: DetailTab) -> Rect {
        let target = self.info.detail_tabs.iter().find(|it| it.tab == tab);
        target.expect("the tab is drawn").area
    }

    /// A view takes the place of this one, as in the loop of a Workspace.
    pub(super) fn change_view(&mut self, id: Option<&str>) {
        let mut preferences = FrontendPreferences::default();
        preferences.capture(&self.app);
        match id {
            Some(id) => self.reopen(id),
            None => self.come_back(false),
        }
        preferences.apply(&mut self.app);
    }
}

/// The table "タブ" of the specification.
#[test]
fn the_tabs_are_at_the_target_and_the_last_one_comes_back() {
    use DetailTab::{Debug, Test};
    for tab in [Debug, Test] {
        let mut watch = Watch::new();
        watch.assert_tab(None);
        watch.press(char('D'));
        // Also before anything runs.
        watch.assert_tab(Some(Debug));
        watch.turn();
        watch.runs();
        if tab == Test {
            watch.press(KeyCode::Tab);
        }
        watch.assert_tab(Some(tab));
        watch.press(char('r'));
        with_tests(&mut watch);
        watch.assert_tab(Some(tab));

        // Another sample, another problem, another source, and the view of another contest.
        let away: [fn(&mut Watch); 4] = [
            |watch| {
                watch.press(char('j'));
                watch.assert_tab(None);
                watch.press(char('k'));
            },
            |watch| {
                watch.press(char('l'));
                watch.assert_tab(None);
                watch.press(char('h'));
            },
            |watch| {
                watch.select(D, "D.2.cpp", 2);
                watch.assert_tab(None);
                watch.select(D, "D.cpp", 2);
            },
            |watch| {
                let generation = watch.generation.clone();
                watch.change_view(Some(OTHER_CONTEST));
                watch.select(D, "D.cpp", 2);
                watch.assert_tab(None);
                watch.generation = generation;
                watch.change_view(None);
                watch.select(D, "D.cpp", 2);
            },
        ];
        for go in away {
            go(&mut watch);
            watch.assert_tab(Some(tab));
        }
        // It ends by itself.
        watch.last().reclaim();
        watch.turn();
        watch.assert_tab(Some(tab));
        watch.last().complete(EndKind::Finished);
        watch.turn();
        watch.assert_tab(Some(tab));
        watch.press(KeyCode::Escape);
        watch.assert_tab(None);
        // The next one begins with its own.
        watch.press(char('D'));
        watch.turn();
        watch.assert_tab(Some(Debug));

        // Stopped, by atc and by the editor. The end of it is not waited for.
        for stop in [
            |watch: &mut Watch| {
                watch.press(KeyCode::Escape);
            },
            |watch: &mut Watch| watch.last().add(Event::StoppedInEditor),
        ] {
            let mut watch = Watch::debugging();
            watch.app.select_detail_tab(tab);
            stop(&mut watch);
            watch.turn();
            watch.assert_tab(None);
        }
        // What comes next is the target, and what ends for it is not.
        let mut watch = Watch::next();
        watch.app.select_detail_tab(tab);
        watch.assert_tab(Some(tab));
        watch.select(D, "D.cpp", 2);
        watch.assert_tab(None);
    }
}

#[test]
fn a_click_selects_a_tab() {
    use DetailTab::{Debug, Test};
    let mut watch = Watch::debugging();
    watch.app.toggle_side_pane();
    watch.screen(78, 20);
    let (test, debug) = (watch.place(Test), watch.place(Debug));
    assert_eq!((test.y, debug.y), (4, 4));
    assert!(test.right() < debug.x);

    // Everywhere on it, and nowhere else.
    for (x, y, tab) in [
        (test.x, test.y, Test),
        (debug.x, debug.y, Debug),
        (test.right() - 1, test.y, Test),
        (debug.right() - 1, debug.y, Debug),
    ] {
        assert!(watch.click(x, y));
        watch.assert_tab(Some(tab));
        watch.screen(78, 20);
        assert!(!watch.click(x, y), "it is selected");
    }
    for (x, y) in [
        (debug.x - 1, debug.y),
        (debug.right(), debug.y),
        (test.x, test.y - 1),
        (test.x, test.y + 1),
    ] {
        watch.click(x, y);
        watch.assert_tab(Some(Debug));
        watch.screen(78, 20);
    }
    // Other buttons and the wheel are not a click.
    for kind in [
        PointerKind::Down(MouseButton::Right),
        PointerKind::Up(MouseButton::Left),
        PointerKind::Move,
        PointerKind::ScrollUp,
    ] {
        watch.pointer(kind, test.x, test.y);
        watch.assert_tab(Some(Debug));
    }

    // Whatever is open has the click.
    watch.dialogs.palette.open();
    assert!(!watch.click(test.x, test.y));
    watch.press(KeyCode::Escape);
    assert!(!watch.dialogs.palette.is_active());
    assert!(watch.dialogs.switch.open());
    assert!(!watch.click(test.x, test.y));
    watch.press(KeyCode::Escape);
    watch.assert_tab(Some(Debug));

    // The rest of what a click does is the same: it withdraws a deletion.
    watch.come_back(true);
    watch.select(D, "D.cpp", 2);
    watch.screen(78, 20);
    assert!(watch.app.arm_user_input_delete(1));
    watch.screen(78, 20);
    let test = watch.place(Test);
    assert!(watch.click(test.x, test.y));
    assert_eq!(watch.app.user_input_delete_armed(), None);
    watch.assert_tab(Some(Test));

    // What was drawn is not there any more. Neither keys nor time are between the two.
    for keep in [Debug, Test] {
        let mut watch = Watch::debugging();
        watch.app.select_detail_tab(keep);
        watch.screen(78, 20);
        let place = watch.place(keep.other());
        watch.now += GAP;
        let click = pointer(PointerKind::Down(MouseButton::Left), place.x, place.y);
        watch.handle(
            [
                TerminalEvent::Key(key(KeyCode::Escape, KeyEventKind::Press)),
                TerminalEvent::Pointer(click),
            ],
            false,
        );
        assert_eq!(watch.app.detail_tab(), keep);
        watch.assert_after_turn("ending abc400/D.cpp#2");
    }
}

/// The examples of the plan.
#[test]
fn the_rows_above_the_details_stay_while_they_scroll() {
    let mut watch = preparing();
    watch.app.toggle_side_pane();
    with_tests(&mut watch);
    watch.last().add(Event::Preparing(PrepareStep::Building));
    watch.turn();
    let head = [
        "D - Distance",
        "  Test WA 4.0ms    [ Debug ]",
        "Tab Switch   D Re-debug   Esc Stop",
        "",
        "sample 2 / 3   Building",
        "",
    ];
    assert_eq!(watch.pane(78, 24)[..6], head);
    watch.runs();
    watch.last().write(Stream::Stdout, "7\n".repeat(50));
    watch.now += GAP;
    let pane = watch.pane(78, 24);
    assert_eq!(pane[..4], head[..4]);
    assert_eq!(pane[4], "sample 2 / 3   Debugging");
    assert!(pane[6].starts_with("▼ Input"), "{}", pane[6]);
    // The scrollbar is that of the details.
    let gutter = watch.info.detail_scrollbar.as_ref().unwrap();
    assert_eq!(gutter.geometry.gutter.y, watch.info.detail_area.y + 6);

    // The wheel turns them also when it is above.
    let area = watch.info.detail_area;
    for y in [area.y, area.y + 1, area.y + 10] {
        let before = watch.app.detail_scroll();
        watch.pointer(PointerKind::ScrollDown, area.x + 1, y);
        assert!(watch.app.detail_scroll() > before);
        let pane = watch.pane(78, 24);
        assert_eq!(pane[..4], head[..4]);
        assert!(!pane[6].contains("Input"));
    }

    // The normal test is what it is without debugging, but for the name of the problem.
    let usual = {
        let mut watch = Watch::new();
        with_tests(&mut watch);
        watch.app.toggle_side_pane();
        let pane = watch.pane(78, 24);
        assert_eq!(pane[0], "D - Distance");
        pane
    };
    watch.press(KeyCode::Tab);
    let pane = watch.pane(78, 24);
    assert_eq!(pane[0], usual[0]);
    assert_eq!(pane[1], "[ Test WA 4.0ms ]    Debug");
    assert_eq!(pane[2..4], head[2..4]);
    assert_eq!(pane[4..], usual[2..usual.len() - 2]);

    // The result, and what is next.
    watch.last().complete(EndKind::Finished);
    watch.turn();
    watch.press(KeyCode::Tab);
    let pane = watch.pane(78, 24);
    assert_eq!(pane[2], "Tab Switch   D Re-debug   Esc Close");
    assert_eq!(pane[4], "sample 2 / 3   Exited (exit code 0)");
    let mut watch = Watch::next();
    assert_eq!(watch.pane(78, 24)[4], "sample 1 / 3   Next");
}

/// The rows as they are drawn, with their colours.
fn rows(watch: &mut Watch, width: usize, height: usize) -> debug_tabs::FixedRows {
    watch.look();
    debug_tabs::fixed_rows(&watch.app, width, height)
}

/// The tabs of a line of `width`, and the colour of what the first one tells.
fn tabs(watch: &mut Watch, width: usize) -> (String, Option<Color>) {
    let line = &rows(watch, width, 100).lines[1];
    let text = line.to_string().trim_end().to_owned();
    let result = line.spans.iter().find_map(|span| span.style.fg);
    (text, result)
}

#[test]
fn the_test_tab_tells_the_newest_result() {
    let ms = Duration::from_millis;
    let mut watch = Watch::debugging();
    watch.press(KeyCode::Tab);
    let check = |watch: &mut Watch, result: &str, color| {
        let expected = format!("[ Test {result} ]    Debug");
        assert_eq!(tabs(watch, 78), (expected, Some(color)));
    };
    check(&mut watch, "-", Color::DarkGray);
    let request = watch.app.queue_run(D).unwrap();
    check(&mut watch, "Queued", Color::Yellow);
    assert!(watch.app.run_started(D, request.run_id));
    check(&mut watch, "Compiling", Color::Yellow);
    let elapsed = ms(3);
    for (event, result, color) in [
        (
            TestEvent::TestRunStarted { total_cases: 3 },
            "Running",
            Color::Yellow,
        ),
        (
            TestEvent::TestCaseWrongAnswer { number: 1, elapsed },
            "Running",
            Color::Yellow,
        ),
        // It has its own as soon as it is over.
        (
            TestEvent::TestCaseAccepted { number: 2, elapsed },
            "AC 3.0ms",
            Color::Green,
        ),
        (
            TestEvent::TestCaseTimedOut { number: 3, elapsed },
            "AC 3.0ms",
            Color::Green,
        ),
    ] {
        watch.app.run_event(D, request.run_id, event);
        check(&mut watch, result, color);
    }
    for (event, result) in [
        (
            TestEvent::TestCaseRuntimeError { number: 2, elapsed },
            "RE 3.0ms",
        ),
        (
            TestEvent::TestCaseTimedOut { number: 2, elapsed },
            "TLE 3.0ms",
        ),
        (
            TestEvent::CompileFailed {
                stderr: "no".into(),
            },
            "CE",
        ),
        (
            TestEvent::CompileTimedOut { elapsed: ms(9000) },
            "Compile TLE",
        ),
    ] {
        let request = watch.app.queue_run(D).unwrap();
        check(&mut watch, "Queued", Color::Yellow);
        watch.app.run_started(D, request.run_id);
        if result.ends_with("ms") {
            let started = TestEvent::TestRunStarted { total_cases: 3 };
            watch.app.run_event(D, request.run_id, started);
        }
        watch.app.run_event(D, request.run_id, event);
        check(&mut watch, result, Color::Red);
    }
    let request = watch.app.queue_run(D).unwrap();
    watch.app.run_started(D, request.run_id);
    watch.app.run_failed(D, request.run_id, "no".into());
    check(&mut watch, "Failed", Color::Red);
}

/// The test of another source goes on while the debugged one is shown again.
#[test]
fn the_test_tab_tells_nothing_of_the_test_of_another_source() {
    let mut watch = Watch::debugging();
    watch.press(KeyCode::Tab);
    let nothing = |watch: &mut Watch| {
        let expected = "[ Test - ]    Debug".to_owned();
        assert_eq!(tabs(watch, 78), (expected, Some(Color::DarkGray)));
    };
    let phase = |watch: &Watch| watch.app.current_problem().unwrap().run.phase;
    watch.select(D, "D.2.cpp", 2);
    let request = watch.app.queue_run(D).unwrap();
    watch.select(D, "D.cpp", 2);
    assert_eq!(phase(&watch), app::RunPhase::Queued);
    nothing(&mut watch);
    assert!(watch.app.run_started(D, request.run_id));
    assert_eq!(phase(&watch), app::RunPhase::Compiling);
    nothing(&mut watch);
    let elapsed = Duration::from_millis(3);
    for event in [
        TestEvent::TestRunStarted { total_cases: 3 },
        TestEvent::TestCaseAccepted { number: 1, elapsed },
        TestEvent::TestCaseAccepted { number: 2, elapsed },
    ] {
        watch.app.run_event(D, request.run_id, event);
        assert_eq!(phase(&watch), app::RunPhase::Running);
        nothing(&mut watch);
    }
    // The details have the room for the name.
    let details = usual_details(&mut watch);
    assert!(details.contains("source     D.2.cpp"), "{details}");

    // Its own test is told as before.
    watch.app.queue_run(D).unwrap();
    let expected = "[ Test Queued ]    Debug".to_owned();
    assert_eq!(tabs(&mut watch, 78), (expected, Some(Color::Yellow)));
}

#[test]
fn a_narrow_or_low_screen_keeps_the_selected_tab() {
    let mut watch = Watch::debugging();
    with_tests(&mut watch);
    for (width, debug, test) in [
        (
            30,
            "  Test WA 4.0ms    [ Debug ]",
            "[ Test WA 4.0ms ]    Debug",
        ),
        (
            28,
            "  Test WA 4.0ms    [ Debug ]",
            "[ Test WA 4.0ms ]    Debug",
        ),
        (27, "  Test WA    [ Debug ]", "[ Test WA ]    Debug"),
        (22, "  Test WA    [ Debug ]", "[ Test WA ]    Debug"),
        (21, "  Test    [ Debug ]", "[ Test ]    Debug"),
        (19, "  Test    [ Debug ]", "[ Test ]    Debug"),
        (18, "[ Debug ]", "[ Test ]"),
        (9, "[ Debug ]", "[ Test ]"),
        (5, "[ De…", "[ Te…"),
    ] {
        for expected in [debug, test] {
            let (text, _) = tabs(&mut watch, width);
            assert_eq!(text, expected, "{width}");
            // Every tab that is drawn can be clicked where it is.
            let places = rows(&mut watch, width, 100).tabs;
            assert_eq!(places.len(), if width > 18 { 2 } else { 1 });
            assert!(places.iter().all(|it| it.column + it.width <= width));
            watch.input([KeyCode::Tab]);
        }
    }
    // Not only by the brackets, but never only by a colour.
    let line = rows(&mut watch, 78, 100).lines.swap_remove(1);
    let bold = (line.spans.iter()).filter(|it| it.style.add_modifier.contains(Modifier::BOLD));
    let bold: String = bold.map(|span| &*span.content).collect();
    assert_eq!(bold, "[ Debug ]");

    // The whole line, or none of the last keys.
    for (width, keys, state) in [
        (
            38,
            "Tab Switch   D Re-debug   Esc Stop",
            "sample 2 / 3   Debugging",
        ),
        (33, "Tab Switch   D Re-debug", "sample 2 / 3   Debugging"),
        (24, "Tab Switch   D Re-debug", "sample 2 / 3   Debugging"),
        (18, "Tab Switch", "Debugging"),
        (8, "", "Debuggi…"),
    ] {
        let lines = rows(&mut watch, width, 100).lines;
        let text = |index: usize| lines[index].to_string().trim_end().to_owned();
        assert_eq!((text(2), text(4)), (keys.into(), state.into()), "{width}");
    }

    const NAME: &str = "D - Distance";
    const TABS: &str = "  Test WA 4.0ms    [ Debug ]";
    const KEYS: &str = "Tab Switch   D Re-debug   Esc Stop";
    const STATE: &str = "sample 2 / 3   Debugging";
    for (height, expected) in [
        (100, &[NAME, TABS, KEYS, "", STATE, ""][..]),
        (9, &[NAME, TABS, KEYS, "", STATE, ""]),
        (8, &[NAME, TABS, "", STATE, ""]),
        (7, &[TABS, "", STATE, ""]),
        (6, &[TABS, STATE, ""]),
        (5, &[TABS, STATE]),
        (2, &[TABS, STATE]),
        (1, &[TABS]),
        (0, &[]),
    ] {
        let lines = rows(&mut watch, 78, height).lines;
        let lines: Vec<_> = lines.iter().map(|line| line.to_string()).collect();
        let lines: Vec<_> = lines.iter().map(|line| line.trim_end()).collect();
        assert_eq!(lines, expected, "{height}");
    }

    // Every size can be drawn and clicked.
    for tab in [DetailTab::Debug, DetailTab::Test] {
        watch.app.select_detail_tab(tab);
        for (width, height) in [(78, 24), (40, 12), (20, 10), (20, 8), (12, 7), (3, 3)] {
            let screen = watch.screen(width, height).concat();
            if (width, height) >= (20, 8) {
                let name = if tab == DetailTab::Debug {
                    "Debug"
                } else {
                    "Test"
                };
                assert!(screen.contains(&format!("[ {name}")), "{width} {height}");
            }
        }
    }
}

/// Nothing that happens to the normal tests or to the selection moves the Debug tab.
#[test]
fn each_tab_keeps_its_folds_and_its_place() {
    let kind = DetailSectionKind::Input;
    let place = |watch: &mut Watch| {
        watch.look();
        let folded = watch.app.detail_fold_state().is_collapsed(kind);
        (folded, watch.app.detail_scroll())
    };
    let mut watch = Watch::new();
    with_tests(&mut watch);
    let normal = usual_details(&mut watch);
    assert!(normal.contains("sample 2 / 3   WA"), "{normal}");
    watch.app.toggle_detail_section(kind);
    watch.app.scroll_detail_down(1);

    watch.press(char('D'));
    watch.turn();
    watch.runs();
    assert_eq!(place(&mut watch), (false, 0));
    watch.app.toggle_detail_section(kind);
    watch.app.scroll_detail_down(3);
    assert_eq!(place(&mut watch), (true, 3));
    watch.press(KeyCode::Tab);
    assert_eq!(place(&mut watch), (true, 1));
    watch.press(KeyCode::Tab);
    assert_eq!(place(&mut watch), (true, 3));

    // Another state, tests that begin and end, and other samples.
    with_tests(&mut watch);
    watch.last().reclaim();
    watch.turn();
    assert_eq!(place(&mut watch), (true, 3));
    for leave in [char('j'), char('l')] {
        watch.press(leave);
        assert_eq!(place(&mut watch), (false, 0));
        watch.press(if leave == char('j') {
            char('k')
        } else {
            char('h')
        });
        assert_eq!(place(&mut watch), (true, 3));
    }
    // The source is gone for a moment.
    watch.select(D, "D.2.cpp", 2);
    watch.select(D, "D.cpp", 2);
    assert_eq!(place(&mut watch), (true, 3));
    // The normal details begin anew with another sample, as ever.
    watch.press(KeyCode::Tab);
    assert_eq!(place(&mut watch), (false, 0));
    with_tests(&mut watch);
    watch.app.toggle_detail_section(kind);
    watch.app.scroll_detail_down(2);

    // Without the tabs they are what they were on theirs.
    watch
        .last()
        .complete(EndKind::RuntimeError { exit_code: 1 });
    watch.turn();
    watch.press(KeyCode::Escape);
    assert_eq!(place(&mut watch), (true, 2));
    watch.app.toggle_detail_section(kind);
    assert_eq!(usual_details(&mut watch), normal);

    // Only a new request takes the Debug tab back to its start.
    watch.press(char('D'));
    assert_eq!(place(&mut watch), (false, 0));
    watch.assert_after_turn(RUNNING);
}

fn usual_details(watch: &mut Watch) -> String {
    watch.look();
    let document = DetailDocument::from_app(&watch.app);
    document.segments().map(|segment| segment.text()).collect()
}

/// What the pointer is on stands out, like the other places that can be clicked.
#[test]
fn the_tab_under_the_pointer_stands_out() {
    let mut watch = Watch::debugging();
    watch.screen(78, 20);
    let place = watch.place(DetailTab::Test);
    assert!(watch.pointer(PointerKind::Move, place.x, place.y));
    assert!(!watch.pointer(PointerKind::Move, place.x + 1, place.y));
    let mut terminal = Terminal::new(TestBackend::new(78, 20)).unwrap();
    let draw = |frame: &mut ratatui::Frame<'_>| {
        view::render_frontend_with_pointer(
            frame,
            &watch.app,
            &mut watch.layout,
            MouseMode::Cells,
            watch.drag.hover_position,
            None,
            false,
            view::FrontendOverlays::default(),
        );
    };
    terminal.draw(draw).unwrap();
    let buffer = terminal.backend().buffer();
    let marked = |x: u16| buffer[(x, place.y)].bg == Color::DarkGray;
    assert!((place.x..place.right()).all(marked));
    assert!(!marked(place.right()));
}
