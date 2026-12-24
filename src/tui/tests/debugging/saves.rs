//! What a save of the source, its removal, and its return change in what the view shows. The
//! debugging goes on, and only what is told about the source changes.

use super::*;
use crate::debugger::{DebuggerError, EndReason, SourceContent};
use crate::tui::message::RunTarget;
use crate::tui::{SavedSource, SavedViewEvent, SavedViewFrontend, SavedViewUpdate};
use ratatui::style::Color;

const OUTDATED: &str = "(outdated)";

/// The two ways in which a view hears of the sources.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Normal,
    CrossContest,
}

const KINDS: [Kind; 2] = [Kind::Normal, Kind::CrossContest];

impl Watch {
    fn of(kind: Kind, state: fn() -> Self) -> Self {
        let mut watch = state();
        watch.app.saved_view_enabled = kind == Kind::CrossContest;
        watch
    }

    fn path(&self, source: &str) -> std::path::PathBuf {
        self.destination.path().join(source)
    }

    fn name(source: &str) -> SourceName {
        SourceName::fixture(&["A", "B", "C", "D", "E"], source)
    }

    /// `content` is saved, and the view gets what its watcher sends for that.
    fn written(&mut self, kind: Kind, problem: usize, source: &str, content: &str) {
        self.write(source, content);
        self.saved(source);
        match kind {
            Kind::Normal => self.message(Message::SourceChanged {
                problem,
                path: self.path(source),
                name: Self::name(source),
                detected_at: self.now,
            }),
            Kind::CrossContest => {
                let target = self.app.run_target(problem);
                let gate = self.generation.source_gate(&target.task_id);
                let revision = gate.select_source(&Self::name(source));
                self.message(Message::WorkspaceSource {
                    target: target.clone(),
                    revision,
                    path: self.path(source),
                    name: Self::name(source),
                });
                self.show_saved(target, source);
            }
        }
        self.settle();
    }

    /// The view of a Cross-Contest Watch goes to the saved source.
    fn show_saved(&mut self, target: RunTarget, source: &str) {
        let saved = SavedSource {
            target,
            path: self.path(source),
            name: Self::name(source),
        };
        let mut view = SavedViewFrontend {
            initial_source: None,
            update: Box::new(move |event| match event {
                SavedViewEvent::Poll { .. } => SavedViewUpdate::Select(saved.clone()),
                SavedViewEvent::ManualCommit => panic!("nothing was chosen by hand"),
            }),
        };
        let destination = self.destination.path().to_owned();
        let events = VecDeque::new();
        poll_saved_view(&mut view, &mut self.app, &destination, &events, false);
    }

    /// `source` is gone, and the view gets what its watcher sends for that.
    fn removed(&mut self, kind: Kind, problem: usize, source: &str) {
        self.world.set(self.path(source), SourceContent::Missing);
        self.saved(source);
        let (path, name) = (self.path(source), Self::name(source));
        match kind {
            Kind::Normal => {
                self.tests();
                self.message(Message::SourceRemoved {
                    problem,
                    path,
                    name,
                });
                let sent = self.run_rx.try_recv().unwrap();
                assert!(matches!(sent, RunWorkerCommand::SourceRemoved { .. }));
            }
            Kind::CrossContest => {
                let target = self.app.run_target(problem);
                let gate = self.generation.source_gate(&target.task_id);
                let revision = gate.remove_source(&name).expect("it is the shown one");
                self.message(Message::WorkspaceSourceRemoved {
                    target,
                    revision,
                    name,
                });
            }
        }
        self.settle();
        assert!(self.app.current_problem().unwrap().source.is_none());
    }

    fn message(&mut self, message: Message) {
        let (tx, rx) = mpsc::channel();
        tx.send(message).unwrap();
        handle_messages(&mut self.app, &rx, &self.run_tx).unwrap();
    }

    fn stop_debugging(&mut self) -> bool {
        self.press(char(':'));
        self.input("stop deb".chars().map(char).chain([KeyCode::Enter]));
        self.turn();
        !self.dialogs.palette.is_active()
    }

    /// The state line of the Debug tab.
    fn told(&mut self) -> String {
        self.look();
        assert_eq!(self.app.shown_tab(), Some(DetailTab::Debug));
        let line = debug_tabs::fixed_rows(&self.app, 78, 100).lines.remove(4);
        let line = line.to_string();
        (line.trim_end().strip_prefix("sample 2 / 3   "))
            .unwrap()
            .to_owned()
    }
}

#[test]
fn a_save_changes_only_what_is_told_about_the_source() {
    for kind in KINDS {
        for (state, name) in [
            (Watch::debugging as fn() -> Watch, "Debugging"),
            (Watch::result, "Exited (exit code 0)"),
        ] {
            let mut watch = Watch::of(kind, state);
            // The first one of an open view.
            watch.written(kind, D, "D.cpp", BUILT);
            watch.tests();
            let before = watch.hub.borrow().describe();
            for (content, mark) in [("2", true), ("2", true), (BUILT, false), ("3", true)] {
                watch.written(kind, D, "D.cpp", content);
                let told = if mark {
                    format!("{name} {OUTDATED}")
                } else {
                    name.to_owned()
                };
                assert_eq!(watch.told(), told, "{kind:?}");
                let title = title(&mut watch, 110);
                let word = name.split(' ').next().unwrap();
                let end = told.replace(name, &format!("▶ {word} D #2"));
                assert!(title.ends_with(&end), "{title}");
                assert_eq!(watch.app.selected_test_case(), Some(1));
                assert_eq!(watch.last().ends.get(), 0);
            }
            // Another source of the problem is another matter. The view goes to it.
            watch.written(kind, D, "D.cpp", BUILT);
            watch.written(kind, D, "D.2.cpp", "4");
            assert_eq!(watch.app.shown_tab(), None);
            assert_eq!(watch.hub.borrow().describe(), before);
            // The normal tests are those of the view alone. In a Cross-Contest Watch, the watcher
            // asks for them.
            let tests = watch.tests();
            let expected = if kind == Kind::Normal { 6 } else { 0 };
            assert_eq!(tests.len(), expected, "{tests:?}");

            watch.select(D, "D.cpp", 2);
            assert_eq!(watch.told(), name);
            watch.press(KeyCode::Escape);
            watch.turn();
            let running = name == "Debugging";
            let left = if running {
                "ending abc400/D.cpp#2"
            } else {
                "nothing"
            };
            watch.assert_state(left);
        }
    }
}

/// Neither the session nor what comes next nor the result ends with the source, and there is always
/// a way to end them.
#[test]
fn without_its_source_the_debugging_goes_on_and_can_be_ended() {
    type State = fn() -> Watch;
    let states: [(State, usize, &str, &str); 3] = [
        (
            Watch::debugging,
            D,
            "running abc400/D.cpp#2!",
            "ending abc400/D.cpp#2!",
        ),
        (
            Watch::result,
            D,
            "result abc400/D.cpp#2!: Finished",
            "nothing",
        ),
        (
            Watch::next,
            E,
            "ending abc400/D.cpp#2 then abc400/E.cpp#1",
            "ending abc400/D.cpp#2",
        ),
    ];
    for kind in KINDS {
        for (state, problem, told, ended) in states {
            let mut watch = Watch::of(kind, state);
            watch.tests();
            let source = if problem == D { "D.cpp" } else { "E.cpp" };
            watch.removed(kind, problem, source);
            watch.assert_state(told);
            // Without the source there is no target: no tabs, and no keys.
            assert_eq!(watch.app.shown_tab(), None);
            let line = title(&mut watch, 110);
            assert_eq!(line.contains(OUTDATED), problem == D, "{line}");
            assert!(line.contains(if problem == D {
                "D #2"
            } else {
                "▶ Next E #1"
            }));
            for code in [KeyCode::Escape, KeyCode::Tab] {
                watch.press(code);
                watch.turn();
                watch.assert_state(told);
            }
            assert!(watch.stop_debugging(), "{kind:?} {told}");
            watch.assert_state(ended);
            if ended != "nothing" {
                watch.ended();
            }
            watch.assert_state("nothing");
            // Nor is a normal test run.
            assert!(watch.tests().is_empty());
        }
    }
}

#[test]
fn a_source_that_comes_back_brings_its_debugging_back() {
    for kind in KINDS {
        for state in [Watch::debugging as fn() -> Watch, Watch::result] {
            for (content, mark) in [(BUILT, ""), ("2", " (outdated)")] {
                for tab in [DetailTab::Debug, DetailTab::Test] {
                    let mut watch = Watch::of(kind, state);
                    if tab == DetailTab::Test {
                        watch.press(KeyCode::Tab);
                    }
                    let name = {
                        let line = title(&mut watch, 110);
                        line.rsplit_once('│').unwrap().1.trim().to_owned()
                    };
                    let samples = watch.samples();
                    watch.removed(kind, D, "D.cpp");
                    assert_eq!(watch.app.shown_tab(), None);
                    // The same name, in the same place.
                    watch.written(kind, D, "D.cpp", content);
                    watch.app.select_sample(1);
                    watch.look();
                    assert_eq!(watch.app.shown_tab(), None);
                    watch.app.select_sample(2);
                    watch.look();
                    assert_eq!(watch.app.shown_tab(), Some(tab), "{kind:?}");
                    let line = title(&mut watch, 110);
                    assert!(line.ends_with(&format!("{name}{mark}")), "{line}");
                    if tab == DetailTab::Test {
                        watch.press(KeyCode::Tab);
                    }
                    let word = name.split(' ').nth(1).unwrap();
                    let told = watch.told();
                    assert!(told.starts_with(word) && told.ends_with(mark), "{told}");
                    assert_eq!(told.contains(OUTDATED), !mark.is_empty());
                    let marked = watch.samples();
                    assert!(marked[1].starts_with(">▶ 2"), "{marked:?} {samples:?}");
                    // The keys are those of the target again.
                    watch.press(KeyCode::Escape);
                    watch.turn();
                    assert!(!watch.hub.borrow().describe().starts_with("r"));
                }
            }
        }
    }
}

/// Without its source, what comes next is not started, and says why.
#[test]
fn a_next_target_without_its_source_says_so() {
    for kind in KINDS {
        let mut watch = Watch::of(kind, Watch::next);
        watch.removed(kind, E, "E.cpp");
        watch.ended();
        watch.assert_state("running abc400/E.cpp#1");
        let missing = "source file not found: E.cpp";
        watch.last().fail(DebuggerError::Target(missing.into()));
        watch.settle();
        watch.assert_state("result abc400/E.cpp#1: StartFailed");
        assert!(title(&mut watch, 110).ends_with("│ ▶ Debug failed E #1"));
        watch.written(kind, E, "E.cpp", "2");
        watch.app.select_sample(1);
        watch.look();
        assert_eq!(watch.app.shown_tab(), Some(DetailTab::Debug));
        let text = watch.pane(200, 20).join("\n");
        assert!(text.contains(missing), "{text}");
        assert!(!title(&mut watch, 110).contains(OUTDATED));
    }
}

/// The parts of the top line about the debugging, with their colours.
fn parts(watch: &mut Watch, width: u16) -> Vec<(String, Color)> {
    let line = watch.top(width);
    let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
    terminal
        .draw(|frame| {
            view::render(frame, &watch.app, &mut watch.layout);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let mut parts: Vec<(String, Color)> = Vec::new();
    let start = line.chars().position(|it| it == '▶').unwrap();
    for x in start..usize::from(width) - 1 {
        let cell = &buffer[(u16::try_from(x).unwrap(), 0)];
        if matches!(cell.symbol(), "─") {
            break;
        }
        match parts.last_mut() {
            Some((text, color)) if *color == cell.fg => text.push_str(cell.symbol()),
            _ => parts.push((cell.symbol().to_owned(), cell.fg)),
        }
    }
    (parts.into_iter())
        .map(|(text, color)| (text.trim().to_owned(), color))
        .filter(|(text, _)| !text.is_empty())
        .collect()
}

#[test]
fn the_top_line_has_the_colour_of_the_state_and_of_what_is_wrong_with_the_source() {
    let mut watch = preparing();
    let one = |text: &str, color| vec![(text.to_owned(), color)];
    assert_eq!(
        parts(&mut watch, 110),
        one("▶ Checking D #2", Color::Yellow)
    );
    watch.runs();
    let debugging = one("▶ Debugging D #2", Color::Cyan);
    assert_eq!(parts(&mut watch, 110), debugging);
    watch.save("D.cpp", "2");
    let outdated = [debugging, one(OUTDATED, Color::Yellow)].concat();
    assert_eq!(parts(&mut watch, 110), outdated);
    // After it, before the names, and then not at all: how the debugging is stays.
    for width in 15..120 {
        let line = watch.top(width);
        assert!(line.contains("▶ Debugging"), "{width}: {line}");
        assert_eq!(line.contains(OUTDATED), width >= 31, "{width}: {line}");
        assert_eq!(line.contains("D #2"), width >= 19, "{width}: {line}");
        assert!(!line.contains("abc400") || line.contains(OUTDATED));
    }

    let world = Rc::clone(&watch.world);
    world.set(
        watch.path("D.cpp"),
        SourceContent::Unreadable("busy".into()),
    );
    watch.saved("D.cpp");
    watch.settle();
    let unchecked = parts(&mut watch, 110).pop();
    assert_eq!(unchecked, one("(source not checked)", Color::Yellow).pop());
}

/// A result stays, but does not follow the view to the other problems. What still goes on does.
#[test]
fn a_result_is_in_the_top_line_only_beside_its_problem() {
    let shown = |watch: &mut Watch| title(watch, 110).contains('▶');
    let mut watch = Watch::result();
    watch.save("D.cpp", "2");
    assert!(shown(&mut watch));
    // Another sample and another source are of the same problem.
    watch.app.next_case();
    assert!(shown(&mut watch));
    watch.select(D, "D.2.cpp", 1);
    assert!(shown(&mut watch));
    watch.select(E, "E.cpp", 1);
    assert!(!shown(&mut watch));
    assert_eq!(title(&mut watch, 110).matches('│').count(), 4);
    watch.reopen(OTHER_CONTEST);
    watch.app.select_problem(D);
    assert!(!shown(&mut watch));
    // It is still there, and still compared.
    watch.save("D.cpp", BUILT);
    watch.reopen(CONTEST);
    watch.select(D, "D.cpp", 2);
    assert!(title(&mut watch, 110).ends_with("│ ▶ Exited D #2"));
    // A next one takes its place.
    watch.select(E, "E.cpp", 1);
    watch.write("E.cpp", "1");
    watch.press(char('D'));
    watch.turn();
    watch.assert_state("running abc400/E.cpp#1");
    watch.app.select_problem(D);
    assert!(title(&mut watch, 110).ends_with("│ ▶ Checking E #1"));

    let mut watch = Watch::debugging();
    watch.last().reclaim();
    watch.turn();
    watch.app.select_problem(0);
    assert!(shown(&mut watch));
}

/// The two texts of the debugger that name the command for a new start.
#[test]
fn a_source_that_changed_before_the_start_says_what_to_press() {
    let build = || DebuggerError::Build {
        message: "the source changed while it was compiled; run the command again".into(),
        output: String::new(),
        source_sha256: BUILT.into(),
    };
    let mut watch = preparing();
    watch.write("D.cpp", "2");
    watch.last().fail(build());
    watch.settle();
    assert_eq!(watch.told(), format!("Debug failed {OUTDATED}"));
    let text = watch.pane(200, 20).join("\n");
    let expected = "the source changed while it was compiled; press D again";
    assert!(text.contains(expected), "{text}");

    let mut watch = preparing();
    watch.last().publish(BUILT);
    watch.write("D.cpp", "2");
    let reason = "D.cpp was changed after it was built; start the debugger again";
    watch.last().complete_for(
        EndReason::Rejected(reason.into()),
        EndKind::StartFailed,
        Reclaim::Reclaimed,
    );
    watch.settle();
    assert_eq!(watch.told(), format!("Debug failed {OUTDATED}"));
    let text = watch.pane(200, 20).join("\n");
    assert!(
        text.contains("D.cpp was changed after it was built; press D again"),
        "{text}"
    );
}
