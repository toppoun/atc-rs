//! The details of the sample that is debugged: what they tell in each state, what the program wrote,
//! and how the selection comes back to them.

use super::*;
use crate::debugger::{
    DebuggerError, EditorUnavailable, EndReason, INSTALL_EDITOR_EXTENSION, NOT_COMPILED, Stream,
};
use crate::tui::app::DetailMode;
use crate::tui::detail::{DetailDocument, DetailSectionKind};
use crate::tui::message::RunKind;

/// Between two looks at what the program wrote.
const LOOK: Duration = Duration::from_millis(100);

const SAMPLE: &str = "▼ Input\ninput 2\n\n▼ Expected\nexpected 2";

impl Watch {
    /// The text of the details, as if they had room for all of it.
    fn details(&mut self) -> String {
        self.look();
        let document = DetailDocument::from_app(&self.app);
        document.segments().map(|segment| segment.text()).collect()
    }

    /// The rows above the details, as if they had room for all of it.
    fn fixed(&mut self) -> Vec<String> {
        self.look();
        let rows = debug_tabs::fixed_rows(&self.app, 200, 200);
        rows.lines
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect()
    }

    /// The details of the Debug tab, below the rows that tell `state`. The bottom line tells what Esc
    /// does.
    #[track_caller]
    fn below(&mut self, state: &str, esc: &str) -> String {
        let fixed = self.fixed();
        let [problem, tabs, blank, sample, end] = &fixed[..] else {
            panic!("{fixed:?}");
        };
        assert_eq!(problem, "D - Distance");
        assert!(tabs.ends_with("    [ Debug ]"), "{tabs}");
        let keys = format!("Tab Switch   D Re-debug   Esc {esc}");
        assert_eq!(self.keys_in(200), keys);
        assert_eq!(*sample, format!("sample 2 / 3   {state}"));
        assert!(blank.is_empty() && end.is_empty());
        self.details()
    }

    fn body(&mut self, kind: DetailSectionKind) -> Option<String> {
        self.look();
        DetailDocument::from_app(&self.app)
            .section_body(kind)
            .map(str::to_owned)
    }

    fn stdout(&mut self) -> String {
        self.body(DetailSectionKind::Actual).unwrap()
    }

    /// The next look at what the program wrote is due.
    fn later(&mut self) {
        self.now += LOOK;
        self.turn();
    }

    fn is_on_target(&mut self) -> bool {
        self.look();
        self.app.is_on_debug_target()
    }
}

#[test]
fn the_details_tell_every_state() {
    let mut watch = preparing();
    assert_eq!(watch.below("Checking", "Stop"), "");
    for (step, state) in [
        (
            PrepareStep::WaitingForEarlier,
            "Waiting for an earlier session",
        ),
        (PrepareStep::Building, "Building"),
    ] {
        watch.last().add(Event::Preparing(step));
        watch.turn();
        assert_eq!(watch.below(state, "Stop"), "");
    }
    for note in ["-O2 was left out", "a warning"] {
        watch.last().add(Event::Note(note.into()));
    }
    watch.last().publish(BUILT);
    watch.turn();
    let notes = "-O2 was left out\na warning";
    // The sample is fixed now, and nothing ran yet.
    assert_eq!(
        watch.below("Waiting for VS Code", "Stop"),
        format!("{notes}\n\n{SAMPLE}")
    );
    watch.runs();
    watch.last().write(Stream::Stdout, "7\n");
    watch.later();
    let run = format!("{notes}\n\n{SAMPLE}\n\n▼ Stdout\n7\n\n▼ Stderr\n(empty)");
    assert_eq!(watch.below("Debugging", "Stop"), run);
    watch.last().reclaim();
    watch.turn();
    assert_eq!(watch.below("Finishing", "Stop"), run);
    watch
        .last()
        .complete(EndKind::RuntimeError { exit_code: 3 });
    watch.turn();
    assert_eq!(watch.below("Runtime Error (exit code 3)", "Close"), run);

    let mut watch = Watch::result();
    let none = format!("{SAMPLE}\n\n▼ Stdout\n(empty)\n\n▼ Stderr\n(empty)");
    assert_eq!(watch.below("Exited (exit code 0)", "Close"), none);

    // An access violation on Windows, and a program that ended without a known exit code.
    let exit_code = -1_073_741_819;
    for (kind, state, reason) in [
        (
            EndKind::RuntimeError { exit_code },
            "Runtime Error (exit code -1073741819)",
            "",
        ),
        (
            EndKind::Unidentified,
            "Ended, but atc could not confirm why",
            "the debug session ended in the editor\n\n",
        ),
    ] {
        let mut watch = Watch::debugging();
        let session = watch.last();
        session.complete_for(EndReason::Finished, kind, Reclaim::Reclaimed);
        watch.turn();
        assert_eq!(watch.below(state, "Close"), format!("{reason}{none}"));
    }

    // Ended in a way that tells nothing about the program: what is known, and its output.
    let mut watch = Watch::debugging();
    watch.last().write(Stream::Stdout, "7\n");
    let kind = EndKind::Unidentified;
    let session = watch.last();
    session.complete_for(EndReason::EditorGone, kind, Reclaim::Reclaimed);
    watch.later();
    assert_eq!(
        watch.below("Ended, but atc could not confirm why", "Close"),
        format!(
            "the editor was closed while the program was debugged\n\n{SAMPLE}\n\n▼ Stdout\n7\n\n\
             ▼ Stderr\n(empty)"
        )
    );

    // The contest was closed: nothing of the session is left.
    let mut watch = Watch::debugging();
    let scope = watch.generation.scope().clone();
    watch.hub.borrow().generations().retired(&scope);
    watch.turn();
    watch.last().complete(EndKind::EndedByCaller);
    watch.turn();
    watch.assert_state("result abc400/D.cpp#2: generation ended");
    assert_eq!(
        watch.below("Debug ended", "Close"),
        "the contest was closed or reloaded"
    );
}

#[test]
fn a_failure_begins_with_its_reason() {
    let build = |message: &str, output: &str| DebuggerError::Build {
        message: message.into(),
        output: output.into(),
        source_sha256: BUILT.into(),
    };
    let editor = |error| DebuggerError::Editor(error);
    let contest = Path::new("abc400");
    let open = "No VS Code window has this contest open.\n\
                Open abc400 (or a folder that contains it)\n\
                in VS Code, then press D again.";
    let mut not_running = open.to_owned();
    if cfg!(windows) {
        not_running +=
            "\n\nIf it is open there already, see the output \"atc Debugger\" in VS Code.";
    }
    for (error, state, text) in [
        (
            build(NOT_COMPILED, "D.cpp:12:5: error: no 'x'\nmore\n"),
            "Compile Error",
            "compiler output\nD.cpp:12:5: error: no 'x'\nmore".into(),
        ),
        (
            build(NOT_COMPILED, "\n"),
            "Compile Error",
            NOT_COMPILED.into(),
        ),
        (
            build("compiling took too long", "a warning"),
            "Debug failed",
            "compiling took too long\n\ncompiler output\na warning".into(),
        ),
        (
            build("it changed; run the command again", ""),
            "Debug failed",
            "it changed; press D again".into(),
        ),
        (
            DebuggerError::Environment("no gdb: install it and run the command again".into()),
            "Debug failed",
            "no gdb: install it and press D again".into(),
        ),
        (
            editor(EditorUnavailable::NotRunning {
                contest: contest.into(),
            }),
            "Debug failed",
            not_running,
        ),
        (
            editor(EditorUnavailable::OtherWorkspace {
                contest: contest.into(),
            }),
            "Debug failed",
            open.into(),
        ),
        (
            editor(EditorUnavailable::NotInstalled),
            "Debug failed",
            format!(
                "The atc debugger extension for VS Code was not found.\n\
                 It is not published. Install it from a copy of the atc-rs repository:\n  \
                 {INSTALL_EDITOR_EXTENSION}"
            ),
        ),
        (
            editor(EditorUnavailable::Incompatible {
                extension: "0.1.0".into(),
                protocol: 1,
            }),
            "Debug failed",
            format!(
                "The atc debugger extension 0.1.0 does not match this atc.\n\
                 Install both again from one copy of the atc-rs repository:\n  \
                 {INSTALL_EDITOR_EXTENSION}\n\
                 Then reload the VS Code windows and press D again."
            ),
        ),
    ] {
        let mut watch = preparing();
        watch.last().fail(error);
        watch.turn();
        assert_eq!(watch.below(state, "Close"), text);
    }

    // It could not even be asked for.
    let mut watch = Watch::new();
    *watch.world.start_error.borrow_mut() = Some("no thread".into());
    watch.press(char('D'));
    watch.turn();
    assert_eq!(watch.below("Debug failed", "Close"), "no thread");
}

/// The rows of the details as they are drawn, for the reason of a compiler that failed.
#[test]
fn the_details_are_drawn_beside_the_samples() {
    let mut watch = preparing();
    watch.app.toggle_side_pane();
    let output = "D.cpp:12:5: error: 'x' was not declared in this scope";
    watch.last().fail(DebuggerError::Build {
        message: NOT_COMPILED.into(),
        output: output.into(),
        source_sha256: BUILT.into(),
    });
    watch.turn();
    assert_eq!(
        watch.pane(78, 20)[..7],
        [
            "D - Distance",
            "  Test -    [ Debug ]",
            "",
            "sample 2 / 3   Compile Error",
            "",
            "compiler output",
            output,
        ]
    );
    assert_eq!(watch.keys_in(78), "Tab Switch   D Re-debug   Esc Close");
}

#[test]
fn a_save_that_could_not_be_compared_is_told() {
    let mut watch = Watch::debugging();
    watch.world.set(
        watch.destination.path().join("D.cpp"),
        crate::debugger::SourceContent::Unreadable("busy".into()),
    );
    watch.saved("D.cpp");
    for _ in 0..60 {
        watch.later();
    }
    watch.assert_state("running abc400/D.cpp#2?");
    let details = watch.below("Debugging (source not checked)", "Stop");
    assert!(details.starts_with("▼ Input\n"), "{details}");
}

/// Neither the sample nor the output of a run is ever shown for another one.
#[test]
fn nothing_of_an_earlier_run_is_shown() {
    let mut watch = Watch::debugging();
    watch.last().write(Stream::Stdout, "first");
    watch.last().write(Stream::Stderr, "first error");
    watch.later();
    assert_eq!(watch.stdout(), "first");

    // The editor restarts it. The next look is not due yet, and a drag does not hold this back.
    watch.last().add(Event::Launching { generation: SECOND });
    turn_while_moving(&mut watch);
    assert_eq!(watch.stdout(), "(empty)");
    assert_eq!(watch.body(DetailSectionKind::Stderr).unwrap(), "(empty)");
    watch.last().write(Stream::Stdout, "second");
    watch.later();
    assert_eq!(watch.stdout(), "second");

    // Debugged anew. The generations begin again with the first.
    watch.press(char('D'));
    watch.ended();
    watch.assert_state("running abc400/D.cpp#2");
    assert_eq!(watch.below("Checking", "Stop"), "");
    watch.last().publish(BUILT);
    watch.turn();
    assert_eq!(watch.below("Waiting for VS Code", "Stop"), SAMPLE);
    watch.runs();
    assert_eq!(watch.stdout(), "(empty)");
    watch.last().write(Stream::Stdout, "third");
    watch.later();
    assert_eq!(watch.stdout(), "third");

    // Another sample.
    watch.app.next_case();
    watch.press(char('D'));
    watch.ended();
    watch.turn();
    assert_eq!(watch.fixed()[3], "sample 3 / 3   Checking");
    assert_eq!(watch.details(), "");
}

/// One turn while a section folds.
fn turn_while_moving(watch: &mut Watch) {
    let kind = DetailSectionKind::Input;
    (watch.drag).toggle_fold_animation(&mut watch.app, kind, watch.now);
    assert!(watch.drag.is_moving());
    watch.turn();
    watch.drag = DetailScrollbarDragState::default();
}

#[test]
fn the_output_is_looked_at_ten_times_a_second_while_it_is_shown() {
    let mut watch = Watch::debugging();
    let session = watch.last();
    session.write(Stream::Stdout, "1");
    // The look at the start of the run was before that.
    assert_eq!(watch.stdout(), "(empty)");
    watch.now += LOOK - Duration::from_millis(1);
    assert!(!watch.look());
    watch.now += Duration::from_millis(1);
    assert!(watch.look());
    assert_eq!((watch.stdout(), session.copies.get()), ("1".into(), 1));

    // Without anything new nothing is copied, and nothing is drawn.
    let revision = watch.app.detail_revision();
    for _ in 0..5 {
        watch.now += LOOK;
        assert!(!watch.look());
    }
    assert_eq!(session.copies.get(), 1);
    assert_eq!(watch.app.detail_revision(), revision);

    // Nor while the details of something else are shown. It is there at once with the tab.
    type Go = fn(&mut Watch);
    let away: [(Go, Go); 2] = [
        (
            |watch| {
                watch.app.previous_case();
            },
            |watch| {
                watch.app.next_case();
            },
        ),
        (
            |watch| {
                watch.input([KeyCode::Tab]);
            },
            |watch| {
                watch.input([KeyCode::Tab]);
            },
        ),
    ];
    for (index, (leave, come_back)) in away.into_iter().enumerate() {
        leave(&mut watch);
        watch.look();
        session.write(Stream::Stdout, "2");
        let revision = watch.app.detail_revision();
        for _ in 0..5 {
            watch.now += LOOK;
            assert!(!watch.look());
        }
        assert_eq!(session.copies.get(), 1 + index);
        assert_eq!(watch.app.detail_revision(), revision);
        come_back(&mut watch);
        assert_eq!(watch.stdout(), format!("1{}", "2".repeat(index + 1)));
    }

    // What a program wrote last stays with its result, also that there was more.
    session.write(Stream::Stdout, "3");
    session.drop_output(Stream::Stdout, 5);
    session.close_output();
    session.complete(EndKind::Finished);
    watch.later();
    assert_eq!(
        watch.stdout(),
        "1223\n(5 more bytes were not kept, so they cannot be shown)"
    );
}

/// A change of the details would give up both.
#[test]
fn new_output_waits_while_a_section_folds_or_the_scrollbar_is_dragged() {
    let mut watch = Watch::debugging();
    watch.screen(78, 16);
    let kind = DetailSectionKind::Stderr;
    (watch.drag).toggle_fold_animation(&mut watch.app, kind, watch.now);
    watch.last().write(Stream::Stdout, "1");
    watch.now += LOOK;
    assert!(!watch.look());
    let now = watch.now;
    assert!(watch.drag.fold_animation_frame(&watch.app, now).is_some());
    assert!(watch.drag.advance_fold_animation(&mut watch.app, now));
    assert!(watch.look());
    assert!(watch.app.detail_fold_state().is_collapsed(kind));
    assert_eq!(watch.stdout(), "1");

    // The details do not fit, so there is a scrollbar.
    watch.last().write(Stream::Stdout, "\n2".repeat(40));
    watch.later();
    watch.screen(78, 16);
    let scrollbar = watch.info.detail_scrollbar.as_ref().expect("a scrollbar");
    let geometry = &scrollbar.geometry;
    let (x, y) = (geometry.gutter.x, geometry.thumb_start_row);
    let down = pointer(PointerKind::Down(MouseButton::Left), x, y);
    watch.events([TerminalEvent::Pointer(down)]);
    assert!(watch.drag.active.is_some());
    watch.last().write(Stream::Stdout, "\n3");
    watch.later();
    watch.screen(78, 16);
    watch.drag.reconcile_render_info(&watch.info);
    assert!(watch.drag.active.is_some());
    assert!(!watch.stdout().ends_with('3'));
    let up = pointer(PointerKind::Up(MouseButton::Left), x, y);
    watch.events([TerminalEvent::Pointer(up)]);
    watch.look();
    assert!(watch.stdout().ends_with('3'));
}

/// However much a program writes, the end of it is there without a count in the background, and
/// where the user scrolled to stays.
#[test]
fn a_long_output_shows_its_end_and_keeps_the_scroll_position() {
    let mut watch = Watch::debugging();
    let line = format!("{}\n", "x".repeat(99));
    for stream in [Stream::Stdout, Stream::Stderr] {
        watch.last().write(stream, line.repeat(1000));
        watch.last().write(stream, "last\n");
    }
    watch.later();
    for body in [
        watch.stdout(),
        watch.body(DetailSectionKind::Stderr).unwrap(),
    ] {
        assert!(body.starts_with(&format!("(earlier output is not shown)\n{line}")));
        assert!(body.ends_with(&format!("{line}last\n")));
        assert!(body.len() < 25 * 1024);
    }
    watch.screen(78, 24);
    assert!(watch.layout.take_analysis_command().is_none());
    watch.app.scroll_detail_down(50);
    let scroll = watch.app.detail_scroll();
    for _ in 0..3 {
        watch.last().write(Stream::Stdout, line.repeat(3));
        watch.later();
        watch.screen(78, 24);
        assert!(watch.layout.take_analysis_command().is_none());
        assert_eq!(watch.app.detail_scroll(), scroll);
    }
}

#[test]
fn the_target_is_selected_when_its_problem_is_entered() {
    for state in [Watch::debugging, Watch::result] {
        let mut watch = state();
        watch.press(char('l'));
        assert_eq!(watch.app.selected_problem(), Some(E));
        assert!(!watch.is_on_target());
        // Together with the key that acts on it.
        let before = watch.hub.borrow().describe();
        watch.now += GAP;
        watch.input([char('h'), KeyCode::Escape]);
        assert!(!watch.is_on_target());
        watch.turn();
        assert_ne!(watch.hub.borrow().describe(), before);
    }

    // Another sample that is selected there stays.
    let mut watch = Watch::debugging();
    watch.press(char('j'));
    assert!(!watch.is_on_target());
    watch.turn();
    assert_eq!(watch.app.case_selection(), Some(CaseSelection::Test(2)));

    // With another source D is not the target.
    let mut watch = Watch::debugging();
    watch.select(D, "D.2.cpp", 1);
    watch.press(char('l'));
    watch.press(char('h'));
    assert!(!watch.is_on_target());
    assert_eq!(watch.app.case_selection(), Some(CaseSelection::Test(0)));
    // The source is opened, which selects the first sample as ever.
    let name = SourceName::fixture(&["A", "B", "C", "D", "E"], "D.cpp");
    let path = watch.destination.path().join("D.cpp");
    let source = SourceState::new(path, name).unwrap();
    watch.app.source_opened(D, source);
    assert!(watch.is_on_target());

    // A sample that waits for the end of another one is the target, and not that other one.
    let mut watch = Watch::next();
    watch.press(char('h'));
    assert!(!watch.is_on_target());
    assert_eq!(watch.app.case_selection(), Some(CaseSelection::Test(0)));
    watch.press(char('l'));
    assert!(watch.is_on_target());
}

/// The Stress view stays until the user leaves it, as it does when a file is opened.
#[test]
fn the_stress_view_stays() {
    let mut watch = Watch::debugging();
    watch.app.queue_stress(D, 1).unwrap();
    watch.press(char('l'));
    watch.press(char('h'));
    assert!(!watch.is_on_target());
    let problem = watch.app.current_problem().unwrap();
    assert_eq!(problem.detail_mode, DetailMode::Stress);
}

/// A view that was opened again has no selected source, so that of the target takes its place.
#[test]
fn the_target_is_selected_in_a_view_that_was_opened_again() {
    let mut watch = Watch::debugging();
    fs::write(watch.destination.path().join("D.cpp"), "").unwrap();
    watch.come_back(false);
    assert!(!watch.is_on_target());
    watch.app.select_problem(D);
    assert!(watch.is_on_target());
    assert_eq!(watch.app.case_selection(), Some(CaseSelection::Test(1)));
    // Nothing runs because of it.
    assert_eq!(watch.tests(), <[&str; 0]>::default());
    watch.press(char('D'));
    watch.assert_after_turn("ending abc400/D.cpp#2 then abc400/D.cpp#2");
    watch.press(KeyCode::Escape);
    watch.assert_after_turn("ending abc400/D.cpp#2");

    // Without the file, or in another contest, nothing is selected.
    let mut watch = Watch::debugging();
    watch.come_back(false);
    watch.app.select_problem(D);
    assert!(!watch.is_on_target());
    assert!(watch.app.current_problem().unwrap().source.is_none());
    fs::write(watch.destination.path().join("D.cpp"), "").unwrap();
    watch.reopen(OTHER_CONTEST);
    watch.app.select_problem(D);
    assert!(!watch.is_on_target());
    assert!(watch.app.current_problem().unwrap().source.is_none());
}

/// Selecting the source of the target for the user must not end or hide anything.
#[test]
fn coming_back_to_the_target_keeps_what_waits_and_what_was_there() {
    let mut watch = Watch::new();
    watch.come_back(true);
    fs::write(watch.destination.path().join("D.cpp"), "").unwrap();
    watch.select(D, "D.cpp", 2);
    with_tests(&mut watch);
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    // A User Input was asked for with this source.
    while !matches!(
        watch.app.case_selection(),
        Some(CaseSelection::UserInput(_))
    ) {
        watch.app.next_case();
    }
    assert!(watch.app.enqueue_selected_user_input());
    let request = watch.app.take_user_input_run_request().unwrap();
    let RunKind::UserInput(input) = &request.kind else {
        panic!("{request:?}");
    };
    let allowed = || (input.start_gate).is_current(input.source_revision, &request.source);
    assert!(allowed());
    watch.come_back(true);
    watch.app.select_problem(D);
    assert!(watch.is_on_target());
    assert!(allowed());
    assert!(!request.source_lifetime.is_retired());

    // The last source was another one: D stays as the view shows it without the debugging.
    let mut watch = Watch::debugging();
    fs::write(watch.destination.path().join("D.cpp"), "").unwrap();
    watch.select(D, "D.2.cpp", 1);
    watch.come_back(false);
    watch.app.select_problem(D);
    assert!(!watch.is_on_target());
    assert!(watch.app.current_problem().unwrap().source.is_none());
}

/// The user stopped `D #2` in the editor.
fn stopped_in_editor() -> Watch {
    let mut watch = Watch::debugging();
    with_tests(&mut watch);
    watch.last().write(Stream::Stdout, "7\n");
    watch.later();
    assert_eq!(watch.stdout(), "7\n");
    watch.last().add(Event::StoppedInEditor);
    watch.turn();
    watch.assert_state("stopped abc400/D.cpp#2");
    watch
}

/// The view does not wait for what is left, and a result never comes back later.
#[test]
fn after_a_stop_in_the_editor_the_normal_view_is_back_at_once() {
    let plain = {
        let mut watch = Watch::new();
        with_tests(&mut watch);
        watch.details()
    };
    let is_plain = |watch: &mut Watch| {
        assert_eq!(watch.details(), plain);
        assert_eq!(watch.samples()[1], ">  2  WA");
        assert!(!watch.is_on_target());
    };
    for (kind, reloads) in [
        (EndKind::StoppedInEditor, false),
        (EndKind::RuntimeError { exit_code: 3 }, false),
        (EndKind::StoppedInEditor, true),
    ] {
        let mut watch = stopped_in_editor();
        is_plain(&mut watch);
        assert!(title(&mut watch, 110).ends_with("│ 2/3 AC │ Stopping D #2"));
        // It is not the target any more, so Esc is what it always was.
        watch.press(KeyCode::Escape);
        watch.assert_after_turn("stopped abc400/D.cpp#2");
        if reloads {
            let retired = watch.generation.scope().clone();
            watch.hub.borrow().generations().retired(&retired);
        }
        watch.last().reclaim();
        watch.turn();
        is_plain(&mut watch);
        assert_eq!(watch.last().ends.get(), usize::from(reloads));
        watch.last().complete(kind);
        watch.assert_after_turn("nothing");
        is_plain(&mut watch);
        assert!(title(&mut watch, 110).ends_with("│ 2/3 AC"));
    }
}

#[test]
fn keys_after_a_stop_in_the_editor_are_for_what_comes_next() {
    // `r` asks for the normal test, which does not wait. It does not end anything.
    let mut watch = stopped_in_editor();
    watch.press(char('r'));
    watch.turn();
    assert_eq!(watch.tests(), ["D.cpp"]);
    watch.assert_state("stopped abc400/D.cpp#2");
    assert_eq!(watch.last().ends.get(), 0);
    let line = title(&mut watch, 110);
    assert!(line.ends_with("│ Queued │ Stopping D #2"), "{line}");

    // `D` starts the next one afterwards, once. Only that needs the end.
    for (problem, name) in [(D, "D"), (E, "E")] {
        let mut watch = stopped_in_editor();
        let first = watch.last();
        if problem == E {
            watch.select(E, "E.cpp", 2);
        }
        for _ in 0..2 {
            watch.press(char('D'));
            watch.turn();
            watch.assert_state(&format!("ending abc400/D.cpp#2 then abc400/{name}.cpp#2"));
        }
        assert_eq!((first.ends.get(), watch.world.started()), (1, 1));
        let line = title(&mut watch, 110);
        assert!(
            line.ends_with(&format!("│ Stopping D #2 │ ▶ Next {name} #2")),
            "{line}"
        );
        first.complete(EndKind::StoppedInEditor);
        watch.assert_after_turn(&format!("running abc400/{name}.cpp#2"));
        assert_eq!(watch.world.started(), 2);
        assert!(watch.tests().is_empty());
    }
}

/// The user stopped it and restarted it in the editor: it is shown again, with the new run.
#[test]
fn a_restart_in_the_editor_after_a_stop_is_shown_again() {
    let mut watch = stopped_in_editor();
    watch.last().add(Event::Launching { generation: SECOND });
    watch.turn();
    watch.assert_state("running abc400/D.cpp#2");
    assert!(watch.is_on_target());
    assert_eq!(watch.samples()[1], ">▶ 2  WA");
    watch.later();
    assert_eq!(watch.stdout(), "(empty)");
    watch.last().write(Stream::Stdout, "8\n");
    watch.later();
    assert_eq!(watch.stdout(), "8\n");

    // atc wants the end already.
    let mut watch = stopped_in_editor();
    watch.press(char('D'));
    watch.last().add(Event::Launching { generation: SECOND });
    watch.assert_after_turn("ending abc400/D.cpp#2 then abc400/D.cpp#2");
}
