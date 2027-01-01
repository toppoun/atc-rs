//! The variables beside the details: where they are, how long they stay, and what the keys and the
//! mouse do with them. What the lines look like is tested with `debug_values::layout`.

use super::*;
use crate::debugger::{
    Kind, Question, Reading, Stream, Values, ValuesSnapshot, ValuesStatus, ValuesView,
};
use crate::tui::debug_values::ValuesPreferences;
use crate::tui::debug_values::program::{
    Program, Random, Whole, key as variable, number, row, table,
};
use ratatui::layout::Rect;
use ratatui::style::Color;
use std::ops::Range;

/// Wide enough for the details and the variables: 50 columns for each.
const WIDE: (u16, u16) = (102, 40);
/// Not wide enough for the last two.
const NARROW: (u16, u16) = (78, 30);

const NOT_AVAILABLE: &str = "Variables are not available";

pub(super) fn ms(milliseconds: u64) -> Duration {
    Duration::from_millis(milliseconds)
}

impl Watch {
    /// `D #2` is debugged on a system that has variables, and its program stands for the first
    /// time. GDB tells them as soon as they are asked for.
    pub(super) fn with_variables(program: &Program) -> Self {
        let mut watch = Self::with_values();
        watch.stops(program);
        watch
    }

    /// The same before the first stop.
    pub(super) fn with_values() -> Self {
        Self::with_preferences(ValuesPreferences::default())
    }

    /// The same for somebody who chose something before.
    fn with_preferences(preferences: ValuesPreferences) -> Self {
        let mut watch = Self::new();
        (watch.app.debug_values_mut()).set_preferences(preferences);
        watch.world.has_values.set(true);
        (watch.size.0, watch.size.1) = WIDE;
        watch.press(char('D'));
        watch.turn();
        watch.runs();
        watch.goes_on();
        watch.draw();
        watch
    }

    pub(super) fn draw(&mut self) -> Vec<String> {
        self.screen(self.size.0, self.size.1)
    }

    /// The session tells this from now on.
    fn tell(&self, status: ValuesStatus, reading: Reading, is_answered: bool) {
        let newest = self.last().views.borrow().len() as u64;
        self.tell_of(newest, status, reading, is_answered);
    }

    /// The same if values are the answer to the view with the number `view`.
    fn tell_of(&self, view: u64, status: ValuesStatus, reading: Reading, is_answered: bool) {
        let session = self.last();
        let mut values = session.values.borrow_mut();
        let stands = |status| matches!(status, ValuesStatus::Stopped(_));
        if stands(status) && !(values.as_ref()).is_some_and(|last| stands(last.status)) {
            session.stops.set(session.stops.get() + 1);
        }
        let answer_to = match &reading {
            Reading::Current(_) => Some(Question {
                stop: session.stops.get(),
                view,
            }),
            Reading::Awaited { last: Some(_), .. } => {
                values.as_ref().and_then(|last| last.answer_to)
            }
            _ => None,
        };
        *values = Some(ValuesSnapshot {
            generation: FIRST,
            revision: 0,
            status,
            reading,
            is_answered,
            answer_to,
            heard_at: self.now,
        });
    }

    /// What the session told last.
    fn reading(&self) -> Reading {
        let session = self.last();
        let values = session.values.borrow();
        (values.as_ref()).map_or(Reading::Nothing, |snapshot| snapshot.reading.clone())
    }

    /// As in the session: since when the values are old does not change before new ones come.
    fn awaited(&self) -> Reading {
        match self.reading() {
            Reading::Current(values) => Reading::Awaited {
                since: self.now,
                last: Some(values),
            },
            awaited @ Reading::Awaited { .. } => awaited,
            Reading::Nothing | Reading::Failed => Reading::Awaited {
                since: self.now,
                last: None,
            },
        }
    }

    pub(super) fn goes_on(&self) {
        self.tell(ValuesStatus::Running, self.awaited(), false);
    }

    /// It stands, and the variables are on their way.
    pub(super) fn stops_without_values(&self) {
        self.tell(ValuesStatus::Stopped(self.now), self.awaited(), false);
    }

    /// It stands there, and everything that is asked for is told at once.
    pub(super) fn stops(&mut self, program: &Program) {
        self.answers(program);
        for _ in 0..3 {
            let view = self.view();
            self.draw();
            if self.view() == view {
                return;
            }
            self.answers(program);
        }
        panic!("it asks again and again: {:?}", self.view());
    }

    /// GDB answers the newest view, and nothing is drawn yet.
    pub(super) fn answers(&self, program: &Program) {
        let values = Arc::new(self.read(program, &self.view()));
        let status = ValuesStatus::Stopped(self.now);
        self.tell(status, Reading::Current(values), true);
    }

    /// As the session gives it (`Feed::take` in `values.rs`).
    fn read(&self, program: &Program, view: &ValuesView) -> Values {
        let mut values = program.read(view);
        if let Some(last) = self.reading().last() {
            values.keep_sizes(last);
        }
        values
    }

    /// GDB answers the view with this number, which can be an earlier one, and the program is there.
    pub(super) fn answers_to(&self, view: u64, program: &Program) {
        let asked = self.last().views.borrow()[view as usize - 1].clone();
        let is_newest = view == self.last().views.borrow().len() as u64;
        let values = Reading::Current(Arc::new(self.read(program, &asked)));
        self.tell_of(view, ValuesStatus::Stopped(self.now), values, is_newest);
    }

    /// The user did something, and what they see then was asked for but is not there yet.
    pub(super) fn unanswered(&self) {
        let session = self.last();
        if let Some(snapshot) = &mut *session.values.borrow_mut() {
            snapshot.is_answered = false;
        }
    }

    /// What was asked for last.
    pub(super) fn view(&self) -> ValuesView {
        self.last()
            .views
            .borrow()
            .last()
            .cloned()
            .unwrap_or_default()
    }

    /// `code` is pressed while the program stands there.
    pub(super) fn press_at(&mut self, code: char, program: &Program) {
        self.press(char(code));
        self.stops(program);
    }

    pub(super) fn values_area(&self) -> Option<Rect> {
        Some(self.app.debug_values().last_drawn()?.lines())
    }

    /// The lines of the variables as they are drawn, without the empty ones at the end.
    #[track_caller]
    pub(super) fn variables(&mut self) -> Vec<String> {
        let screen = self.draw();
        let area = self.values_area().expect("the variables are drawn");
        let mut lines: Vec<_> = screen[usize::from(area.y)..usize::from(area.bottom())]
            .iter()
            .map(|line| {
                let cells = line.chars().skip(area.x.into()).take(area.width.into());
                cells.collect::<String>().trim_end().to_owned()
            })
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    #[track_caller]
    fn assert_variables(&mut self, expected: &str) {
        let expected: Vec<_> = expected.trim_matches('\n').lines().collect();
        let lines = self.variables();
        assert_eq!(lines, expected, "\n{}\n", lines.join("\n"));
    }

    /// The array whose name has another colour, or nothing.
    pub(super) fn mark(&mut self) -> String {
        self.draw();
        let area = self.values_area().expect("the variables are drawn");
        let mut terminal = Terminal::new(TestBackend::new(self.size.0, self.size.1)).unwrap();
        let draw = |frame: &mut ratatui::Frame<'_>| {
            view::render(frame, &self.app, &mut self.layout);
        };
        terminal.draw(draw).unwrap();
        let buffer = terminal.backend().buffer();
        // The names are at the start of their lines.
        (area.y..area.bottom())
            .flat_map(|y| (area.x + 2..area.x + 12).map(move |x| &buffer[(x, y)]))
            .filter(|cell| cell.fg == Color::Cyan)
            .map(|cell| cell.symbol())
            .collect()
    }

    /// Which rows and which elements of a row are drawn of an array, and the line with its name.
    #[track_caller]
    pub(super) fn part(&self, function: &str, name: &str) -> [Range<u64>; 2] {
        let drawn = self.app.debug_values().last_drawn().unwrap();
        let entry = drawn.entry(&variable(function, name));
        let entry = entry.unwrap_or_else(|| panic!("{name} is not on the screen"));
        [&entry.rows, &entry.columns].map(|part| part.shown.clone())
    }

    /// To a place where nothing lights up.
    pub(super) fn mouse_leaves(&mut self) {
        self.pointer(PointerKind::Move, 0, 0);
    }

    pub(super) fn at(&self, x: u16, y: u16, kind: PointerKind) -> TerminalEvent {
        TerminalEvent::Pointer(pointer(kind, x, y))
    }
}

/// A line without the room between its parts.
fn words(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn array(from: u32, to: u32) -> Whole {
    row(from..to)
}

fn grid(rows: u32, columns: u32) -> Whole {
    table((0..rows).map(|row| (0..columns).map(|column| row * columns + column).collect()))
}

/// An array of 200 elements, one of 100 × 100, and a function with an array of the same name.
fn program() -> Program {
    Program::main([
        ("n", number(200)),
        ("a", array(0, 200)),
        ("dp", grid(100, 100)),
    ])
}

fn in_solve() -> Program {
    program().called("solve", [("a", array(500, 700))])
}

// ---------------------------------------------------------------------------------------------
// The place.

#[test]
fn the_variables_are_beside_the_details() {
    let small = Program::main([("n", number(4)), ("a", array(1, 4))]);
    let mut watch = Watch::with_variables(&small);
    watch.assert_variables("main\n  n = 4\n\n  a = {1, 2, 3}");
    let pane = watch.pane(WIDE.0, WIDE.1);
    // Half of the width for both, from the name of the problem down to the bottom line.
    assert_eq!(watch.info.detail_area.width, 100);
    let details = |line: &str| {
        line.chars()
            .take(50)
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    for (row, text) in [
        "D - Distance",
        "  Test -    [ Debug ]",
        "",
        "sample 2 / 3   Debugging",
        "",
        "▼ Input",
        "input 2",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(details(&pane[row]), text, "{row}");
    }
    let right = |line: &String| line.chars().skip(50).collect::<String>();
    assert_eq!(right(&pane[0]), "│main");
    assert_eq!(right(&pane[1]), "│  n = 4");
    assert!(pane.iter().all(|line| right(line).starts_with('│')));
    let area = watch.info.detail_area;
    assert_eq!(pane.len(), usize::from(area.height));
    assert_eq!(area.bottom(), WIDE.1 - 3, "the frame and the bottom line");
    let keys = "Tab Switch   D Re-debug   Esc Stop   V Variables";
    assert_eq!(watch.keys_in(WIDE.0), keys);

    // The mark of a source that changed is above the details.
    watch.save("D.cpp", "2");
    let pane = watch.pane(WIDE.0, WIDE.1);
    assert_eq!(details(&pane[3]), "sample 2 / 3   Debugging (outdated)");
    assert_eq!(right(&pane[1]), "│  n = 4");
    watch.app.show_shortcut_help();
    let footer = watch.footer(160);
    assert!(
        footer.contains("Esc stop   V variables   t submit"),
        "{footer}"
    );
}

#[test]
fn there_is_room_for_both_from_80_columns_on() {
    let mut watch = Watch::with_variables(&program());
    for (samples, width, is_beside) in [
        (true, 80 + 20 + 2, true),
        (true, 79 + 20 + 2, false),
        (false, 80 + 2, true),
        (false, 79 + 2, false),
    ] {
        if watch.app.side_pane_enabled() != samples {
            watch.app.toggle_side_pane();
        }
        watch.screen(width, 30);
        assert_eq!(watch.values_area().is_some(), is_beside, "{width}");
        // What does not fit is not read.
        assert_eq!(watch.view().is_visible, is_beside, "{width}");
    }
    // The size of what is asked for is that of the area.
    watch.screen(82, 30);
    let (area, size) = (watch.values_area().unwrap(), watch.view().size);
    assert_eq!((area.width, size.width()), (38, 38));
    assert_eq!(size.columns(), 13);
}

#[test]
fn v_hides_them_or_shows_them_instead_of_the_details() {
    let small = Program::main([("n", number(4))]);
    let input = |watch: &mut Watch| {
        let pane = watch.pane(watch.size.0, watch.size.1);
        pane.iter().any(|line| line.contains("▼ Input"))
    };
    let mut watch = Watch::with_variables(&small);
    let shown = |watch: &mut Watch| {
        watch.stops(&small);
        let input = input(watch);
        let variables = watch.values_area().map(|_| watch.variables());
        if let Some(variables) = &variables {
            assert_eq!(variables[..], ["main", "  n = 4"]);
        }
        assert_eq!(watch.view().is_visible, variables.is_some());
        (input, variables.is_some())
    };
    assert_eq!(shown(&mut watch), (true, true));
    assert!(watch.press(char('V')));
    assert_eq!(shown(&mut watch), (true, false));

    // Narrow: first the details, and `V` is another setting there.
    watch.size = NARROW;
    assert_eq!(shown(&mut watch), (true, false));
    watch.press(char('V'));
    assert_eq!(shown(&mut watch), (false, true));
    let pane = watch.pane(NARROW.0, NARROW.1);
    // The rows above stay, with the tabs and the state.
    assert_eq!(pane[1], "  Test -    [ Debug ]");
    assert_eq!(pane[3], "sample 2 / 3   Debugging");
    assert_eq!(pane[5], "main");
    watch.size = WIDE;
    assert_eq!(shown(&mut watch), (true, false));

    // Both stay for the next session, and for the view of the next contest.
    watch.press(KeyCode::Escape);
    watch.ended();
    watch.change_view(None);
    watch.select(D, "D.cpp", 2);
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    assert_eq!(shown(&mut watch), (true, false));
    watch.size = NARROW;
    assert_eq!(shown(&mut watch), (false, true));
    watch.press(char('V'));
    assert_eq!(shown(&mut watch), (true, false));
}

/// `V` is as quick as `s`: every press counts, however soon after the last one it comes.
#[test]
fn every_v_switches_at_once() {
    for (size, code) in [(WIDE, 's'), (WIDE, 'V'), (NARROW, 's'), (NARROW, 'V')] {
        let mut watch = Watch::with_variables(&program());
        watch.size = size;
        watch.stops(&program());
        let is_on = |watch: &mut Watch| {
            watch.draw();
            if code == 's' {
                return watch.app.samples_pane_enabled();
            }
            let is_visible = watch.values_area().is_some();
            assert_eq!(watch.view().is_visible, is_visible);
            is_visible
        };
        let mut expected = is_on(&mut watch);
        for gap in [0, 1, 30, 33, 33, 500, 699, 700] {
            watch.now += ms(gap);
            assert!(watch.input([char(code)]), "{code} after {gap} ms");
            expected = !expected;
            assert_eq!(is_on(&mut watch), expected, "{code} after {gap} ms");
        }
        // Several that came together, with a drawing after each and without one.
        for presses in 1..=5 {
            watch.input(vec![char(code); presses]);
            expected ^= presses % 2 == 1;
            assert_eq!(is_on(&mut watch), expected, "{code} {presses} times");
            watch.undrawn(vec![char(code); presses]);
            expected ^= presses % 2 == 1;
            assert_eq!(is_on(&mut watch), expected, "{code} {presses} times");
        }
        // A terminal that tells a repeat as such.
        let repeat = TerminalEvent::Key(key(char(code), KeyEventKind::Repeat));
        assert!(!watch.events([repeat]), "{code}");
        assert_eq!(is_on(&mut watch), expected, "{code} held down");
    }
}

/// Between two quick `V` the program can have gone on. What was there before does not come back, not
/// even for the moment until GDB answers.
#[test]
fn quick_switching_ends_with_the_values_of_now() {
    let program = |n: i32| Program::main([("n", number(n))]);
    for size in [WIDE, NARROW] {
        let mut watch = Watch::with_variables(&program(1));
        watch.size = size;
        watch.draw();
        if watch.values_area().is_none() {
            watch.input([char('V')]);
        }
        watch.stops(&program(1));
        watch.assert_variables("main\n  n = 1");
        // It stands there all the time: they are there again at once.
        for _ in 0..3 {
            watch.input([char('V')]);
            watch.draw();
            assert_eq!(watch.values_area(), None);
            watch.input([char('V')]);
            watch.unanswered();
            watch.assert_variables("main\n  n = 1");
        }

        for n in 2..6 {
            watch.now += ms(30);
            watch.input([char('V')]);
            watch.draw();
            assert_eq!(watch.values_area(), None);
            // As the session tells it while nobody sees them.
            watch.tell(ValuesStatus::Running, Reading::Nothing, false);
            watch.draw();
            let stopped = ValuesStatus::Stopped(watch.now);
            watch.tell(stopped, Reading::Nothing, false);
            for _ in 0..3 {
                watch.now += ms(1);
                watch.input([char('V')]);
                let (since, last) = (watch.now, None);
                watch.tell(stopped, Reading::Awaited { since, last }, false);
                watch.assert_variables("");
                // And away and back once more before the answer came.
                watch.input([char('V')]);
                watch.tell(stopped, Reading::Nothing, false);
                watch.draw();
                assert_eq!(watch.values_area(), None);
            }
            watch.input([char('V')]);
            watch.stops(&program(n));
            watch.assert_variables(&format!("main\n  n = {n}"));
        }
    }
}

/// The details are where they were, also if they were drawn in between.
#[test]
fn quick_switching_leaves_the_details_where_they_were() {
    for size in [WIDE, NARROW] {
        let mut watch = Watch::with_variables(&program());
        watch.size = size;
        watch.last().write(Stream::Stdout, "7\n".repeat(100));
        watch.now += GAP;
        watch.stops(&program());
        let area = watch.info.detail_area;
        watch.pointer(PointerKind::ScrollDown, area.x + 3, area.y + 9);
        let before = watch.pane(size.0, size.1);
        let scroll = watch.app.detail_scroll();
        assert!(scroll > 0);
        for _ in 0..10 {
            watch.now += ms(30);
            watch.input([char('V')]);
            watch.draw();
        }
        assert_eq!(watch.app.detail_scroll(), scroll);
        assert_eq!(watch.pane(size.0, size.1), before);
    }
}

/// Nothing is read for a screen without them, and what is there when they come back is what the
/// program has at that moment.
#[test]
fn they_are_only_asked_for_while_they_are_visible() {
    type Step = fn(&mut Watch);
    let away: [(&str, Step, Step); 4] = [
        (
            "the Test tab",
            |watch| _ = watch.press(KeyCode::Tab),
            |watch| _ = watch.press(KeyCode::Tab),
        ),
        (
            "another sample",
            |watch| _ = watch.press(char('j')),
            |watch| _ = watch.press(char('k')),
        ),
        (
            "another problem",
            |watch| _ = watch.press(char('l')),
            |watch| _ = watch.press(char('h')),
        ),
        (
            "another source",
            |watch| watch.select(D, "D.2.cpp", 2),
            |watch| watch.select(D, "D.cpp", 2),
        ),
    ];
    for (name, go, back) in away {
        let mut watch = Watch::with_variables(&program());
        assert!(watch.view().is_visible);
        go(&mut watch);
        watch.draw();
        assert_eq!(watch.view(), ValuesView::default(), "{name}");
        assert_eq!(watch.values_area(), None, "{name}");
        back(&mut watch);
        watch.stops(&Program::main([("n", number(5))]));
        watch.assert_variables("main\n  n = 5");
    }
}

#[test]
fn the_area_is_there_from_the_request_to_the_end() {
    let mut watch = Watch::new();
    watch.world.has_values.set(true);
    watch.size = WIDE;
    watch.draw();
    assert_eq!(watch.values_area(), None);
    watch.press(char('D'));
    // Before anything runs it is empty.
    let is_empty = |watch: &mut Watch| assert_eq!(watch.variables(), [""; 0]);
    is_empty(&mut watch);
    watch.turn();
    is_empty(&mut watch);
    watch.runs();
    is_empty(&mut watch);
    watch.stops(&program());
    assert_eq!(watch.variables()[1], "  n = 200");
    // The program ends, then the session.
    watch.tell(ValuesStatus::Exited, Reading::Nothing, false);
    is_empty(&mut watch);
    watch.last().reclaim();
    watch.turn();
    is_empty(&mut watch);
    watch.last().complete(EndKind::Finished);
    watch.turn();
    watch.draw();
    assert_eq!(watch.values_area(), None);
    let keys = "Tab Switch   D Re-debug   Esc Close";
    assert_eq!(watch.keys_in(WIDE.0), keys);
    // There is nothing to hide then, and nothing changes for the next one.
    assert!(!watch.press(char('V')));
    watch.press(char('D'));
    watch.turn();
    is_empty(&mut watch);
}

/// As on macOS: everything is as it was before there were variables.
#[test]
fn without_variables_there_is_no_area_and_no_key() {
    let mut watch = Watch::debugging();
    watch.last().values.replace(Some(ValuesSnapshot {
        generation: FIRST,
        revision: 0,
        status: ValuesStatus::Unavailable,
        reading: Reading::Nothing,
        is_answered: false,
        answer_to: None,
        heard_at: watch.now,
    }));
    let before = watch.pane(WIDE.0, WIDE.1);
    let keys = "Tab Switch   D Re-debug   Esc Stop";
    assert_eq!(watch.keys_in(WIDE.0), keys);
    for code in ['V', '[', ']', 'H', 'J', 'K', 'L'] {
        assert!(!watch.press(char(code)), "{code}");
    }
    assert_eq!(watch.pane(WIDE.0, WIDE.1), before);
    assert_eq!(watch.values_area(), None);
    assert!(watch.last().views.borrow().is_empty());
    assert_eq!(watch.app.selected_problem(), Some(D));
}

// ---------------------------------------------------------------------------------------------
// The time.

#[test]
fn a_step_replaces_the_values_and_a_long_run_takes_them_away() {
    let at = |n: u32| Program::main([("n", number(n))]);
    let mut watch = Watch::with_variables(&at(1));
    // Steps that are over soon.
    for n in 2..5 {
        watch.goes_on();
        watch.now += ms(100);
        let expected = format!("main\n  n = {}", n - 1);
        watch.assert_variables(&expected);
        watch.stops_without_values();
        watch.now += ms(50);
        watch.assert_variables(&expected);
        watch.stops(&at(n));
        watch.assert_variables(&format!("main\n  n = {n}"));
    }
    watch.goes_on();
    watch.now += ms(199);
    watch.assert_variables("main\n  n = 4");
    watch.now += ms(1);
    // The loop notices it without anything else.
    assert!(watch.look());
    watch.assert_variables("Running...");
    watch.now += ms(5000);
    assert!(!watch.look());
    // At the stop after that they come in a moment, and nothing tells of a failure before.
    watch.stops_without_values();
    watch.now += ms(20);
    watch.assert_variables("Running...");
    watch.stops(&at(9));
    watch.assert_variables("main\n  n = 9");
}

#[test]
fn values_that_do_not_come_are_not_the_ones_before() {
    let mut watch = Watch::with_variables(&program());
    let old = watch.variables();
    watch.goes_on();
    watch.now += ms(10);
    watch.stops_without_values();
    watch.now += ms(189);
    assert_eq!(watch.variables(), old);
    // Counted from when the program went on.
    watch.now += ms(1);
    assert_ne!(watch.variables(), old);
    watch.now += ms(10);
    watch.assert_variables(NOT_AVAILABLE);
    // It is as before with the next stop.
    watch.goes_on();
    watch.stops(&program());
    assert_eq!(watch.variables(), old);

    // `F10` again and again, without any values: the old ones do not stay longer.
    let start = watch.now;
    for _ in 0..20 {
        watch.goes_on();
        watch.now += ms(15);
        watch.stops_without_values();
        watch.now += ms(15);
        let is_old = watch.variables() == old;
        assert_eq!(is_old, watch.now - start < ms(200));
    }

    // They could not be read there.
    watch.tell(ValuesStatus::Stopped(watch.now), Reading::Failed, true);
    watch.assert_variables(NOT_AVAILABLE);
    watch.stops(&program());
    assert_eq!(watch.variables(), old);
    // Nothing comes from this run any more.
    watch.tell(ValuesStatus::Unavailable, Reading::Nothing, false);
    watch.assert_variables(NOT_AVAILABLE);
}

#[test]
fn before_the_first_stop_the_program_is_running() {
    let mut watch = Watch::with_values();
    watch.assert_variables("");
    watch.now += ms(200);
    watch.assert_variables("Running...");
    watch.stops(&program());
    assert_eq!(watch.variables()[1], "  n = 200");

    // GDB has not told of itself: that is so while it starts, however long that takes, but not for
    // long while the program runs.
    let mut watch = Watch::new();
    watch.world.has_values.set(true);
    watch.size = WIDE;
    watch.press(char('D'));
    watch.turn();
    let connecting = |watch: &Watch| {
        watch.tell(ValuesStatus::Connecting, watch.awaited(), false);
    };
    connecting(&watch);
    watch.now += ms(30_000);
    watch.assert_variables("");
    watch.runs();
    watch.assert_variables("");
    watch.now += ms(999);
    watch.assert_variables("");
    watch.now += ms(1);
    watch.assert_variables(NOT_AVAILABLE);
    // It did after all.
    watch.stops(&program());
    assert_eq!(watch.variables()[1], "  n = 200");
}

#[test]
fn nothing_tells_of_a_failure_when_they_are_shown_again() {
    let mut watch = Watch::with_variables(&program());
    let before = watch.variables();
    watch.press(char('V'));
    watch.draw();
    assert_eq!(watch.values_area(), None);
    // It stopped meanwhile, and nobody asked for the variables.
    watch.goes_on();
    watch.now += ms(5000);
    watch.tell(ValuesStatus::Stopped(watch.now), Reading::Nothing, false);
    watch.now += ms(5000);
    watch.press(char('V'));
    let stopped = watch.now - ms(5000);
    let since = watch.now;
    let last = None;
    watch.tell(
        ValuesStatus::Stopped(stopped),
        Reading::Awaited { since, last },
        false,
    );
    watch.now += ms(199);
    watch.assert_variables("");
    watch.stops(&program());
    assert_eq!(watch.variables(), before);
}

// ---------------------------------------------------------------------------------------------
// The keys.

#[test]
fn the_keys_select_an_array_and_move_only_that_one() {
    let program = program();
    let mut watch = Watch::with_variables(&program);
    let line = |watch: &mut Watch, at: usize| words(&watch.variables()[at]);
    // Nothing is selected, and the keys move the first one that is visible.
    assert_eq!(watch.mark(), "");
    let first = line(&mut watch, 3);
    assert_eq!(first, "a = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, …}");
    assert!(!watch.press(char('H')), "it is at its start");
    // It has no rows.
    assert!(!watch.press(char('J')));
    assert!(!watch.press(char('K')));
    assert_eq!(watch.mark(), "");

    // Half of the 11 that are visible. For a moment it tells where that is, over the last ones.
    watch.press_at('L', &program);
    assert_eq!(watch.mark(), "a");
    let told = "a = {…, 5, 6, 7, 8, 9, 10, 11, … 5–13 / 200";
    assert_eq!(line(&mut watch, 3), told);
    watch.now += ms(999);
    assert!(!watch.look());
    watch.now += ms(1);
    assert!(watch.look(), "the loop notices the end of that moment");
    let moved = "a = {…, 5, 6, 7, 8, 9, 10, 11, 12, 13, …}";
    assert_eq!(line(&mut watch, 3), moved);
    watch.press_at('H', &program);
    watch.press_at('H', &program);
    watch.now += ms(1000);
    assert_eq!(line(&mut watch, 3), first);
    assert!(!watch.press(char('H')), "it is at its start");
    watch.press_at('L', &program);

    watch.press_at(']', &program);
    assert_eq!(watch.mark(), "dp");
    // Only a table that is selected tells where it is, and it has no more rows than the others.
    let variables = watch.variables();
    assert_eq!(words(&variables[3]), moved);
    assert_eq!(words(&variables[5]), "dp rows 0–4 / 100 cols 0–6 / 100");
    assert_eq!(variables.len(), 11);
    watch.press_at('J', &program);
    watch.press_at('J', &program);
    watch.press_at('L', &program);
    let variables = watch.variables();
    assert!(
        variables[5].ends_with("rows 4–8 / 100   cols 3–9 / 100"),
        "{variables:?}"
    );
    assert!(
        variables[6].starts_with("   4 ↑ … 403  404"),
        "{variables:?}"
    );
    assert!(
        variables[10].starts_with("   8 ↓ … 803  804"),
        "{variables:?}"
    );
    watch.press_at('K', &program);
    assert!(line(&mut watch, 5).contains("rows 2–6 / 100"));

    // The first and the last stay at the ends, and every array keeps its place.
    watch.press_at(']', &program);
    assert_eq!(watch.mark(), "dp");
    watch.press_at('[', &program);
    assert_eq!(line(&mut watch, 3), moved);
    watch.press_at('[', &program);
    assert_eq!(watch.mark(), "a");
    // The other keys do what they always do.
    assert_eq!(watch.app.selected_problem(), Some(D), "nothing else");
    watch.press(char('l'));
    assert_eq!(watch.app.selected_problem(), Some(E));
}

/// Until the answer is there, everything of the array is what it was.
#[test]
fn an_array_moves_once_the_elements_are_there() {
    let program = program();
    let mut watch = Watch::with_variables(&program);
    // The number of the first element, as it is drawn and as the array tells it.
    let place = |watch: &mut Watch| {
        let line = watch.variables()[3].clone();
        let [_, columns] = watch.part("main", "a");
        let first = line.split(['{', ',', ' ']).find_map(|it| it.parse().ok());
        assert_eq!(first, Some(columns.start), "{line}");
        if line.contains(" / 200") {
            let range = format!("{}–{} / 200", columns.start, columns.end - 1);
            assert!(line.ends_with(&range), "{line}");
        }
        columns.start
    };
    assert_eq!(place(&mut watch), 0);
    // Held down: each time the keys go on from the one before.
    for _ in 0..5 {
        watch.now += ms(30);
        watch.undrawn([char('L'); 4]);
        watch.unanswered();
        assert_eq!(place(&mut watch), 0);
    }
    let asked = |watch: &Watch| watch.view().parts[&variable("main", "a")];
    assert_eq!(asked(&watch).column, Some(100));
    watch.stops(&program);
    assert_eq!(place(&mut watch), 100);

    // The program goes on meanwhile, and what comes is for the place that was asked for last.
    watch.undrawn([char('L'); 4]);
    watch.goes_on();
    watch.now += ms(20);
    assert_eq!(place(&mut watch), 100);
    watch.stops_without_values();
    assert_eq!(place(&mut watch), 100);
    watch.stops(&program);
    assert_eq!(place(&mut watch), 112);
    // What was read already is there at once.
    watch.input([char('L')]);
    watch.unanswered();
    assert_eq!(place(&mut watch), 115);
}

#[test]
fn the_last_element_stops_at_the_edge() {
    let program = program();
    let mut watch = Watch::with_variables(&program);
    let mut last = watch.part("main", "a");
    for _ in 0..200 {
        watch.now += ms(30);
        if !watch.input([char('L')]) {
            break;
        }
        watch.stops(&program);
        let now = watch.part("main", "a");
        assert_ne!(now, last, "every press shows something else");
        last = now;
    }
    watch.now += ms(1000);
    let end = "a = {…, 193, 194, 195, 196, 197, 198, 199}";
    assert_eq!(words(&watch.variables()[3]), end);
    assert_eq!(last[1], 193..200);
    // The first press back is one from there.
    watch.press_at('H', &program);
    assert_eq!(watch.part("main", "a")[1], 190..196);

    // Many presses at once, past the end.
    watch.now += GAP;
    watch.undrawn([char('L'); 100]);
    watch.unanswered();
    watch.stops(&program);
    assert_eq!(watch.part("main", "a"), last);
    watch.press_at('H', &program);
    assert_eq!(watch.part("main", "a")[1], 190..196);

    // The same with rows.
    watch.press_at(']', &program);
    watch.now += GAP;
    watch.undrawn([char('J'); 100]);
    watch.stops(&program);
    assert!(watch.variables()[5].contains("rows 95–99 / 100"));
    assert!(!watch.press(char('J')));
    watch.press_at('K', &program);
    assert!(watch.variables()[5].contains("rows 93–97 / 100"));
}

#[test]
fn the_selection_and_the_places_stay_for_the_same_variable() {
    let mut watch = Watch::with_variables(&in_solve());
    let in_main = |watch: &Watch| watch.part("main", "a")[1].start;
    let solve = |watch: &Watch| watch.part("solve", "a")[1].start;
    for _ in 0..3 {
        watch.press_at(']', &in_solve());
    }
    assert_eq!((watch.mark(), solve(&watch)), ("a".into(), 0));
    watch.press_at('L', &in_solve());
    let moved = solve(&watch);
    assert!(moved > 0);
    // The one with the same name in `main` is another one.
    assert_eq!(in_main(&watch), 0);

    // Back in `main`, which has nothing that is selected, and in the function again.
    watch.goes_on();
    watch.stops(&program());
    assert_eq!((watch.mark(), in_main(&watch)), ("".into(), 0));
    watch.goes_on();
    watch.stops(&in_solve());
    assert_eq!((watch.mark(), solve(&watch)), ("a".into(), moved));

    // Whoever moves the first one selects it.
    watch.stops(&program());
    watch.press_at('L', &program());
    watch.stops(&in_solve());
    let first = in_main(&watch);
    assert!(first > 0);
    assert_eq!(solve(&watch), moved);

    // Also for the next session of the source, and not for another source.
    let next = |watch: &mut Watch, source: &str| {
        watch.press(KeyCode::Escape);
        watch.ended();
        watch.select(D, source, 2);
        watch.write(source, BUILT);
        watch.press(char('D'));
        watch.turn();
        watch.runs();
        watch.stops(&program());
        in_main(watch)
    };
    assert_eq!(next(&mut watch, "D.cpp"), first);
    assert_eq!(next(&mut watch, "D.2.cpp"), 0);
    // And for the first one again after that, also in a view that takes the place of this one.
    assert_eq!(next(&mut watch, "D.cpp"), first);
    watch.press(KeyCode::Escape);
    watch.ended();
    let preferences = watch.app.debug_values().preferences();
    watch.come_back(false);
    watch.app.debug_values_mut().set_preferences(preferences);
    assert_eq!(next(&mut watch, "D.2.cpp"), 0);
    assert_eq!(next(&mut watch, "D.cpp"), first);
}

/// The type of a variable is no part of its key, and there is nothing to open in a string.
#[test]
fn a_string_in_the_place_of_a_folded_array_is_shown() {
    let with = |s: Whole| Program::main([("n", number(1)), ("s", s)]);
    let array = with(row([1, 2, 3]));
    let string = with(Whole::One(Kind::Text, "\"abc\"".into()));
    let mut watch = Watch::with_variables(&array);
    let area = watch.values_area().unwrap();
    watch.pointer(PointerKind::Down(MouseButton::Left), area.x + 2, area.y + 3);
    watch.stops(&array);
    let folded = "main\n  n = 1\n\n▶ s  3";
    watch.assert_variables(folded);
    for value in [&string, &with(Whole::Unreadable)] {
        watch.goes_on();
        watch.stops(value);
        let lines = watch.variables();
        let text = if std::ptr::eq(value, &string) {
            "  s = \"abc\""
        } else {
            "  s (unreadable)"
        };
        assert_eq!(lines[3], text);
    }
    // It is one again.
    watch.goes_on();
    watch.stops(&array);
    watch.assert_variables(folded);
}

#[test]
fn an_array_that_becomes_shorter_ends_at_the_edge() {
    let of = |length: u32| Program::main([("a", array(0, length))]);
    let mut watch = Watch::with_variables(&of(200));
    watch.now += GAP;
    watch.undrawn([char('L'); 8]);
    watch.stops(&of(200));
    watch.now += ms(1000);
    let far = watch.variables()[1].clone();
    assert!(far.starts_with("  a = {…, 40, 41,"), "{far}");
    for (length, expected) in [
        (50, "{…, 40, 41, 42, 43, 44, 45, 46, 47, …}"),
        (40, "{…, 31, 32, 33, 34, 35, 36, 37, 38, 39}"),
        (20, "{…, 11, 12, 13, 14, 15, 16, 17, 18, 19}"),
        (3, "{0, 1, 2}"),
        (0, "{}"),
        (20, "{…, 11, 12, 13, 14, 15, 16, 17, 18, 19}"),
    ] {
        watch.goes_on();
        watch.stops(&of(length));
        let line = words(&watch.variables()[1]);
        assert_eq!(line, format!("a = {expected}"), "{length}");
    }
    // It is as long again, and where it was.
    watch.stops(&of(200));
    assert_eq!(watch.variables()[1], far);
}

/// What is visible is read without a selection. If there is no room for all of it, the one that is
/// selected comes first.
#[test]
fn an_array_that_did_not_fit_is_read_once_it_is_selected() {
    let program = Program::main([
        ("a", array(0, 3)),
        ("late", Whole::Late(array(5, 8).into())),
    ]);
    let mut watch = Watch::with_variables(&program);
    watch.assert_variables("main\n  a = {0, 1, 2}\n  late (limit exceeded)");
    let order = |watch: &Watch| watch.view().order;
    let [a, late] = ["a", "late"].map(|name| variable("main", name));
    assert_eq!(order(&watch), [a.clone(), late.clone()]);
    // It is not asked for again and again.
    let asked = watch.last().views.borrow().len();
    for _ in 0..5 {
        watch.goes_on();
        watch.stops(&program);
    }
    assert_eq!(watch.last().views.borrow().len(), asked);

    watch.press_at(']', &program);
    assert_eq!(watch.mark(), "a");
    watch.press(char(']'));
    watch.unanswered();
    watch.assert_variables("main\n  a = {0, 1, 2}\n  late (limit exceeded)");
    assert_eq!(watch.mark(), "late");
    assert_eq!(order(&watch), [late, a]);
    watch.stops(&program);
    watch.assert_variables("main\n  a = {0, 1, 2}\n  late = {5, 6, 7}");

    // The first one that is visible comes first if nobody selected any.
    let late = |name| (name, Whole::Late(array(5, 8).into()));
    let watch = &mut Watch::with_variables(&Program::main([late("a"), late("b")]));
    watch.assert_variables("main\n  a = {5, 6, 7}\n  b (limit exceeded)");
}

#[test]
fn the_keys_need_the_area() {
    let program = program();
    let codes = ['[', ']', 'H', 'J', 'K', 'L'];
    let nothing_happens = |watch: &mut Watch, codes: &[char], context: &str| {
        let changes = watch.app.debug_values().changes();
        for code in codes {
            assert!(!watch.press(char(*code)), "{code} {context}");
        }
        assert_eq!(watch.app.debug_values().changes(), changes, "{context}");
        assert_eq!(watch.app.selected_problem(), Some(D), "{context}");
    };
    let mut watch = Watch::with_variables(&program);
    watch.press(char('V'));
    watch.draw();
    nothing_happens(&mut watch, &codes, "hidden");
    watch.press(char('V'));
    watch.press(KeyCode::Tab);
    watch.draw();
    nothing_happens(&mut watch, &codes, "on the Test tab");
    nothing_happens(&mut watch, &['V'], "on the Test tab");
    watch.press(KeyCode::Tab);
    watch.press(char('j'));
    watch.draw();
    nothing_happens(&mut watch, &codes, "at another sample");
    nothing_happens(&mut watch, &['V'], "at another sample");
    watch.press(char('k'));
    watch.stops(&program);
    // Neither for a dialog.
    watch.dialogs.palette.open();
    let changes = watch.app.debug_values().changes();
    watch.press(char('L'));
    watch.press(char('V'));
    assert_eq!(watch.app.debug_values().changes(), changes);
    watch.press(KeyCode::Escape);
    // While nothing is there to select.
    watch.goes_on();
    watch.now += ms(300);
    watch.assert_variables("Running...");
    nothing_happens(&mut watch, &codes, "while it runs");
    // With other modifiers it is another key.
    watch.stops(&program);
    let mut pressed = key(char('L'), KeyEventKind::Press);
    pressed.modifiers.control = true;
    assert!(!watch.events([TerminalEvent::Key(pressed)]));
    assert_eq!(watch.app.debug_values().changes(), changes);
}

// ---------------------------------------------------------------------------------------------
// More than fits.

/// More arrays than there is room for, and a function below them.
fn many() -> Program {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    Program::main(names.map(|name| (name, grid(20, 3)))).called("solve", [("r", array(0, 3))])
}

#[test]
fn an_array_that_is_selected_is_scrolled_into_view() {
    let mut watch = Watch::with_variables(&many());
    let visible = |watch: &mut Watch, name: &str| {
        let variables = watch.variables();
        variables.iter().any(|line| *line == format!("  {name}"))
    };
    assert_eq!(watch.variables()[0], "main");
    assert!(!watch.variables().iter().any(|line| line == "solve"));
    let height = usize::from(watch.values_area().unwrap().height);
    assert!(watch.app.debug_values().last_drawn().unwrap().max_scroll() > 0);
    for name in ["a", "b", "c", "d", "e", "f", "g", "h", "r"] {
        watch.press_at(']', &many());
        assert_eq!(watch.mark(), name);
        // All of it.
        let variables = watch.variables();
        let function = if name == "r" { "solve" } else { "main" };
        let drawn = watch.app.debug_values().last_drawn().unwrap();
        let entry = drawn.entry(&variable(function, name)).unwrap();
        let lines = if name == "r" { 1 } else { 6 };
        assert_eq!(entry.lines.len(), lines, "{name}: {variables:?}");
        assert!(entry.lines.end <= height, "{name}: {variables:?}");
        assert!(entry.head.is_some(), "{name}: {variables:?}");
    }
    assert!(watch.variables().iter().any(|line| line == "solve"));
    assert!(!visible(&mut watch, "a"));
    for name in ["h", "g", "f", "e", "d", "c", "b", "a"] {
        watch.press_at('[', &many());
        assert_eq!(watch.mark(), name);
    }
    // Steps leave it where it is.
    watch.press_at(']', &many());
    let before = watch.variables();
    watch.goes_on();
    watch.stops(&many());
    assert_eq!(watch.variables(), before);
}

#[test]
fn the_wheel_turns_the_side_on_which_it_is() {
    let mut watch = Watch::with_variables(&many());
    watch.last().write(Stream::Stdout, "7\n".repeat(100));
    watch.now += GAP;
    let first = watch.variables();
    let all = {
        let mut watch = Watch::with_values();
        watch.size.1 = 100;
        watch.stops(&many());
        watch.variables()
    };
    let values = watch.values_area().unwrap();
    let details = watch.info.detail_area;
    let revision = watch.app.detail_revision();

    // On the variables, on the line beside them, on their scrollbar, and beside the tabs.
    for (turns, (x, y)) in [
        (values.x + 3, values.y + 5),
        (values.x - 1, values.y + 5),
        (values.right(), values.y + 5),
        (values.x + 3, details.y + 1),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(watch.pointer(PointerKind::ScrollDown, x, y));
        let scrolled = watch.variables();
        assert_eq!(scrolled[..10], all[3 * (turns + 1)..][..10]);
    }
    assert_eq!(watch.app.detail_scroll(), 0);
    assert_eq!(watch.app.detail_revision(), revision, "the details stay");
    for _ in 0..4 {
        watch.pointer(PointerKind::ScrollUp, values.x, values.y);
        watch.draw();
    }
    assert_eq!(watch.variables(), first);
    assert!(!watch.pointer(PointerKind::ScrollUp, values.x, values.y));

    // On the details, and on the rows above them. As long as it turns it goes on with the variables.
    watch.now += ms(250);
    for (x, y) in [
        (details.x + 3, values.y + 5),
        (details.x + 3, details.y + 1),
    ] {
        let before = watch.app.detail_scroll();
        assert!(watch.pointer(PointerKind::ScrollDown, x, y));
        assert!(watch.app.detail_scroll() > before);
        assert_eq!(watch.variables(), first);
    }

    // At the end the last line is the last one, and the place stays while there is less.
    watch.now += ms(250);
    for _ in 0..100 {
        watch.pointer(PointerKind::ScrollDown, values.x, values.y);
        watch.draw();
    }
    let end = watch.variables();
    assert_eq!(end.len(), usize::from(values.height));
    assert_eq!(end.last().unwrap(), "  r = {0, 1, 2}");
    watch.goes_on();
    watch.now += ms(500);
    watch.assert_variables("Running...");
    assert!(!watch.pointer(PointerKind::ScrollUp, values.x, values.y));
    watch.stops(&many());
    assert_eq!(watch.variables(), end);
}

/// A click on its name folds it, and one on its values selects it.
#[test]
fn a_click_on_an_array_selects_it() {
    let program = program();
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let revision = watch.app.detail_revision();
    let left = PointerKind::Down(MouseButton::Left);
    // A value, and behind the last one.
    for x in [area.x + 7, area.right() - 4] {
        for (y, name) in [(6, "dp"), (3, "a"), (8, "dp"), (3, "a")] {
            assert!(watch.pointer(left, x, area.y + y));
            assert_eq!(watch.mark(), name);
        }
    }
    watch.mouse_leaves();
    let open = watch.variables();
    // Before a row, too.
    watch.pointer(left, area.x, area.y + 8);
    assert_eq!(watch.mark(), "dp");
    watch.pointer(left, area.x + 7, area.y + 3);
    // Not an array, nothing, the edges, and another button.
    for (kind, x, y) in [
        (left, area.x + 3, area.y + 1),
        (left, area.x + 3, area.y + 4),
        (left, area.x + 3, area.bottom() - 1),
        (left, area.right(), area.y + 5),
        (
            PointerKind::Down(MouseButton::Right),
            area.x + 3,
            area.y + 5,
        ),
    ] {
        // The mouse comes there first, and what is below it can light up.
        watch.pointer(PointerKind::Move, x, y);
        assert!(!watch.pointer(kind, x, y), "{x} {y}");
        watch.mouse_leaves();
        assert_eq!(watch.mark(), "a");
    }
    // The line beside them is held and changes its colour, and no array is selected.
    assert!(watch.pointer(left, area.x - 1, area.y + 5));
    assert_eq!(watch.mark(), "a");
    watch.pointer(PointerKind::Up(MouseButton::Left), area.x - 1, area.y + 5);

    // The names: only how long it is stays there, and then it is as it was.
    for x in [area.x, area.x + 2, area.x + 3] {
        // Only GDB can tell how long all of its rows are.
        let before = watch.variables();
        assert!(watch.pointer(left, x, area.y + 5));
        watch.mouse_leaves();
        watch.unanswered();
        assert_eq!(watch.variables(), before);
        watch.stops(&program);
        assert_eq!(watch.mark(), "dp");
        let folded = watch.variables();
        assert_eq!(folded[..5], open[..5]);
        assert_eq!(folded[5..], ["▶ dp  100 × 100"]);
        // It has no rows and no columns to move, and it can be selected as before.
        for code in ['H', 'J', 'K', 'L'] {
            assert!(!watch.press(char(code)), "{code}");
        }
        watch.pointer(left, area.x + 1, area.y + 5);
        watch.mouse_leaves();
        watch.stops(&program);
        assert_eq!(words(&watch.variables()[6]), words(&open[6]));
        assert_eq!(watch.variables().len(), open.len());
    }
    assert!(watch.pointer(left, area.x, area.y + 3));
    watch.unanswered();
    assert_eq!(watch.variables()[3], "▶ a  200");
    watch.stops(&program);
    assert_eq!(watch.variables()[3], "▶ a  200");
    // The name of a function folds all of it.
    for column in 0..4 {
        assert!(watch.pointer(left, area.x + column, area.y));
        watch.stops(&program);
        watch.assert_variables("▶ main  3 variables");
        assert!(watch.pointer(left, area.x, area.y));
        watch.stops(&program);
        assert_eq!(watch.variables()[3], "▶ a  200");
    }
    watch.mouse_leaves();
    assert!(!watch.pointer(left, area.x + 4, area.y));
    assert_eq!(watch.app.detail_revision(), revision);

    // The sections of the details can still be clicked, but not where the variables are.
    let header = watch.info.detail_section_headers[0].area;
    assert!(header.right() < area.x);
    watch.pointer(left, header.x, header.y);
    assert_ne!(watch.app.detail_revision(), revision);
}

#[test]
fn what_was_clicked_is_what_was_drawn() {
    let mut watch = Watch::with_variables(&program());
    let area = watch.values_area().unwrap();
    let press = |code| TerminalEvent::Key(key(char(code), KeyEventKind::Press));
    let left = PointerKind::Down(MouseButton::Left);
    // `V` hides them, and in their place there is a section of the details then.
    let click = watch.at(area.x + 3, area.y + 5, left);
    watch.now += GAP;
    watch.events([press('V'), click]);
    watch.draw();
    assert_eq!(watch.values_area(), None);
    watch.press(char('V'));
    watch.stops(&program());
    assert_eq!(watch.mark(), "", "the click was not for the array");

    // `]` scrolls another array to where it was.
    let mut watch = Watch::with_variables(&many());
    let (row, name) = {
        let mut other = Watch::with_variables(&many());
        for _ in 0..8 {
            other.press_at(']', &many());
        }
        let variables = other.variables();
        let row = variables.iter().position(|line| line == "  f").unwrap();
        (row as u16 + 2, "f")
    };
    let click = watch.at(area.x + 3, area.y + row, left);
    let events = (0..8).map(|_| press(']')).chain([click]);
    watch.now += GAP;
    watch.events(events);
    assert_eq!(watch.mark(), name);
}

/// Where there is no room for both, nothing of the details is left while the variables are there.
#[test]
fn in_a_narrow_view_the_variables_have_the_whole_place() {
    let mut watch = Watch::with_variables(&many());
    watch.size = NARROW;
    watch.last().write(Stream::Stdout, "7\n".repeat(100));
    watch.now += GAP;
    watch.draw();
    let area = watch.info.detail_area;
    watch.pointer(PointerKind::ScrollDown, area.x + 3, area.y + 9);
    let details = watch.pane(NARROW.0, NARROW.1);
    let scroll = watch.app.detail_scroll();
    assert!(scroll > 0);

    watch.press(char('V'));
    watch.stops(&many());
    let values = watch.values_area().unwrap();
    assert_eq!((values.x, values.width), (area.x, area.width - 1));
    assert!(watch.info.detail_section_headers.is_empty());
    assert!(watch.info.detail_scrollbar.is_none());
    // The wheel is for them alone, wherever it is.
    for y in [area.y + 1, area.y + 9] {
        let before = watch.variables();
        assert!(watch.pointer(PointerKind::ScrollDown, area.x + 3, y));
        assert_ne!(watch.variables(), before);
    }
    assert_eq!(watch.app.detail_scroll(), scroll);
    // The tabs are above them.
    let test = watch.place(DetailTab::Test);
    watch.click(test.x, test.y);
    watch.assert_tab(Some(DetailTab::Test));
    watch.press(KeyCode::Tab);

    // The details come back as they were.
    watch.press(char('V'));
    assert_eq!(watch.pane(NARROW.0, NARROW.1), details);
}

// ---------------------------------------------------------------------------------------------
// A program from the start to the end of its loops.

/// Every step of
///
/// ```cpp
/// int n, w; cin >> n >> w;
/// vector<int> a(n); for (auto& x : a) cin >> x;
/// vector dp(n + 1, vector<int>(w + 1));
/// rep(i, n) rep(j, w + 1) { dp[i + 1][j] = dp[i][j]; if (j >= a[i]) { int v = ...; ... } }
/// ```
fn knapsack() -> Vec<Program> {
    let (a, w) = ([3, 5, 7, 2], 40);
    let mut dp = vec![vec![0_u32; w + 1]; a.len() + 1];
    let mut steps = Vec::new();
    let mut step = |dp: &Vec<Vec<u32>>, i: Option<usize>, j: Option<usize>, v: Option<u32>| {
        let mut variables = vec![("n", number(a.len())), ("w", number(w))];
        variables.push(("a", row(a)));
        variables.push(("dp", table(dp.clone())));
        variables.extend(i.map(|i| ("i", number(i))));
        variables.extend(j.map(|j| ("j", number(j))));
        variables.extend(v.map(|v| ("v", number(v))));
        steps.push(Program::main(variables));
    };
    step(&dp, None, None, None);
    for i in 0..a.len() {
        step(&dp, Some(i), None, None);
        for j in 0..=w {
            step(&dp, Some(i), Some(j), None);
            dp[i + 1][j] = dp[i][j];
            step(&dp, Some(i), Some(j), None);
            if j >= a[i] as usize {
                let v = dp[i][j - a[i] as usize] * 100 + a[i];
                let v = v % 100_000;
                step(&dp, Some(i), Some(j), Some(v));
                dp[i + 1][j] = dp[i + 1][j].max(v);
                step(&dp, Some(i), Some(j), Some(v));
            }
        }
    }
    step(&dp, None, None, None);
    steps
}

#[test]
fn stepping_through_loops_keeps_the_place_and_makes_no_gaps() {
    let steps = knapsack();
    let mut watch = Watch::with_variables(&steps[0]);
    watch.press_at(']', &steps[0]);
    watch.press_at(']', &steps[0]);
    watch.press_at('L', &steps[0]);
    let wanted = watch.view().parts;
    assert_eq!(watch.mark(), "dp");
    let mut views = watch.last().views.borrow().len();
    for (at, program) in steps.iter().enumerate() {
        watch.goes_on();
        watch.now += ms(16);
        let before = watch.variables();
        assert!(before[0] == "main", "step {at}: {before:?}");
        watch.stops_without_values();
        assert_eq!(watch.variables(), before, "step {at}");
        watch.stops(program);

        let lines = watch.variables();
        let context = format!("step {at}:\n{}", lines.join("\n"));
        // What is declared now, and nothing in the place of what is not.
        let names: Vec<_> = (program.functions[0].1.iter())
            .filter(|(_, value)| matches!(value, Whole::One(Kind::Number, _)))
            .map(|(name, _)| *name)
            .collect();
        let end = lines.iter().position(String::is_empty).unwrap();
        let shown: Vec<_> = (lines[1..end].iter())
            .flat_map(|line| line.trim().split("    "))
            .map(|variable| variable.split(' ').next().unwrap())
            .collect();
        assert_eq!(shown, names, "{context}");
        assert!(
            end == 2 || lines[1].len() + "    v = 12345".len() > 48,
            "{context}"
        );
        let lines = &lines[end..];
        assert_eq!(lines[..3], ["", "  a = {3, 5, 7, 2}", ""], "{context}");
        assert!(lines[3].starts_with("  dp  "), "{context}");
        assert_eq!(lines.len(), 4 + 5, "{context}");
        // The columns are as wide as what is visible, and they begin at the same element.
        let first = lines[3].split("cols ").nth(1).unwrap().split('–').next();
        let place = wanted[&variable("main", "dp")];
        assert_eq!(
            first,
            Some(&*place.column.unwrap().to_string()),
            "{context}"
        );
        let rest = |line: &String| line.split("│ … ").nth(1).unwrap().to_owned();
        let has_narrow_start = lines[4..].iter().any(|line| !rest(line).starts_with(' '));
        assert!(has_narrow_start, "{context}");
    }
    // Nothing but the steps was asked for.
    let now = watch.last().views.borrow().len();
    views = now - views;
    assert_eq!(views, 0);
}

/// Values of any form reach the screen as they were told.
#[test]
fn what_is_drawn_is_what_the_session_told() {
    let mut watch = Watch::with_values();
    let values = Values {
        is_too_deep: true,
        functions: Vec::new(),
    };
    let reading = Reading::Current(Arc::new(values));
    watch.tell(ValuesStatus::Stopped(watch.now), reading, true);
    watch.assert_variables("main\n  (unreadable: too deep)");
    // Where no function of the source runs there is nothing, and that is no failure.
    watch.stops(&Program::default());
    watch.assert_variables("");
    assert!(watch.view().parts.is_empty());
}

// ---------------------------------------------------------------------------------------------
// Answers that come late.

/// What the program has at its `n`th moment. An element tells what it is, where it is, and of which
/// moment it is.
fn moment(n: u64, random: &mut Random) -> Program {
    let of = |place: u64| (n % 90 + 10) * 100_000 + place;
    let grid = |rows: u64, columns: u64| {
        table((0..rows).map(|row| (0..columns).map(|at| of(row * 100 + at)).collect()))
    };
    let names = ["b", "c", "d", "e"];
    let mut variables = vec![("n", number(n)), ("a", row((0..random.below(99)).map(of)))];
    variables.extend(names.map(|name| (name, grid(random.below(60), 1 + random.below(60)))));
    let program = Program::main(variables);
    if random.is_one_of(2) {
        return program;
    }
    let (rows, columns) = (random.below(60), 1 + random.below(60));
    program.called("solve", [("g", grid(rows, columns))])
}

/// Everything on the screen is of one moment, and every value is where the numbers beside it say.
/// Returns that moment, if there is any.
#[track_caller]
pub(super) fn assert_one_moment(watch: &mut Watch) -> Option<u64> {
    let lines = watch.variables();
    let context = lines.join("\n");
    let drawn = watch.app.debug_values().last_drawn()?.clone();
    let mut moments = Vec::new();
    for line in &lines {
        if let Some(n) = line.strip_prefix("  n = ") {
            // The bar of an array that is held is as long as the screen is high.
            let n = n.split(' ').next().unwrap();
            moments.push(n.parse::<u64>().unwrap());
        }
    }
    let mut check = |cells: &str, first: u64, what: &str| {
        let cells = cells
            .split([',', ' ', '{', '}'])
            .filter(|it| !it.is_empty());
        // A number that is cut off by the range is none.
        for (at, value) in cells.filter_map(|it| it.parse::<u64>().ok()).enumerate() {
            assert_eq!(value % 100_000, first + at as u64, "{what}:\n{context}");
            moments.push(value / 100_000 - 10);
        }
    };
    for name in ["a", "b", "c", "d", "e", "g"] {
        let functions = ["main", "solve", "other"];
        let mut entries = functions.iter().map(|it| drawn.entry(&variable(it, name)));
        let Some(entry) = entries.find_map(|entry| entry) else {
            continue;
        };
        if entry.is_folded || entry.lines.is_empty() {
            continue;
        }
        let head = entry.head.and_then(|line| lines.get(line));
        let (rows, columns) = (&entry.rows, &entry.columns);
        if name == "a" {
            let head = head.unwrap();
            let (cells, range) = match head.rsplit_once("  ") {
                Some((cells, range)) if range.contains(" / ") => (cells, Some(range)),
                _ => (head.as_str(), None),
            };
            check(cells, columns.shown.start, name);
            assert!(range.is_none_or(|range| range == columns.range(false)));
            continue;
        }
        if let Some((_, range)) = head.and_then(|head| head.split_once("rows ")) {
            assert!(range.starts_with(&rows.range(false)), "{context}");
        }
        if let Some((_, range)) = head.and_then(|head| head.split_once("cols ")) {
            let range = range.trim_end_matches([' ', '│', '┃']);
            assert_eq!(range, columns.range(false), "{context}");
        }
        let first = entry.lines.start + usize::from(entry.head.is_some());
        for (at, line) in (first..entry.lines.end).enumerate() {
            let line = lines.get(line).map_or("", String::as_str);
            let edge = line.find(['│', '↑', '↓', '↕']);
            let edge = edge.unwrap_or_else(|| panic!("{line:?} of {entry:?}:\n{context}"));
            let (index, cells) = line.split_at(edge);
            let row = rows.shown.start + at as u64;
            assert_eq!(
                index.trim().parse(),
                Ok(row),
                "{line:?} of {entry:?}:\n{context}"
            );
            check(cells, row * 100 + columns.shown.start, name);
        }
    }
    let moment = moments.first().copied();
    assert!(
        moments.iter().all(|it| it % 90 == moment.unwrap() % 90),
        "{moments:?}:\n{context}"
    );
    moment
}

/// The user moves and folds things, and makes them higher and lower, while the program stands, goes
/// on, and changes its values, and answers come early, late, or never, also those to earlier questions. No screen has anything of two
/// moments, nothing goes back to an earlier one, and what was there before the program went on is
/// gone after 0.2 seconds. In the end there is what the user wants to see.
#[test]
fn late_answers_mix_nothing_and_bring_nothing_back() {
    for seed in 0..25 {
        let mut random = Random(seed);
        let mut n = 1;
        let mut program = moment(n, &mut random);
        let mut watch = Watch::with_variables(&program);
        // When the program left the stops, and the last moment of each.
        let mut left: Vec<(u64, Instant)> = Vec::new();
        let (mut shown, mut answered) = (0, watch.last().views.borrow().len() as u64);
        for step in 0..50 {
            watch.now += ms([0, 1, 5, 30, 90][random.below(5) as usize]);
            let area = watch.values_area().unwrap();
            let anywhere = |random: &mut Random| {
                let x = area.x + random.below(u64::from(area.width) + 1) as u16;
                (x, area.y + random.below(area.height.into()) as u16)
            };
            match random.below(16) {
                0 | 1 => {
                    let key = [']', '['][random.below(2) as usize];
                    watch.input([char(key)]);
                }
                2..=4 => {
                    let key = ['H', 'J', 'K', 'L'][random.below(4) as usize];
                    watch.undrawn(vec![char(key); 1 + random.below(9) as usize]);
                }
                5 | 6 => {
                    let kind = [PointerKind::ScrollDown, PointerKind::ScrollUp];
                    let kind = kind[random.below(2) as usize];
                    for _ in 0..random.below(5) {
                        watch.pointer(kind, area.x, area.y);
                    }
                }
                7 => {
                    let line = random.below(area.height.into()) as u16;
                    let left = PointerKind::Down(MouseButton::Left);
                    watch.pointer(left, area.x + 2, area.y + line);
                }
                // Whatever is there: a bar, an edge, a button, or nothing.
                12 | 13 => {
                    let (x, y) = anywhere(&mut random);
                    watch.pointer(PointerKind::Down(MouseButton::Left), x, y);
                }
                14 => {
                    for _ in 0..random.below(5) {
                        let (x, y) = anywhere(&mut random);
                        let event = watch.at(x, y, PointerKind::Drag(MouseButton::Left));
                        watch.handle([event], random.is_one_of(2));
                    }
                }
                15 => {
                    let (x, y) = anywhere(&mut random);
                    watch.pointer(PointerKind::Up(MouseButton::Left), x, y);
                }
                // The user changes a variable in VS Code.
                8 => {
                    n += 1;
                    program = moment(n, &mut random);
                }
                _ => {
                    watch.goes_on();
                    left.push((n, watch.now));
                    watch.now += ms(random.below(20));
                    if random.is_one_of(2) {
                        assert_one_moment(&mut watch);
                    }
                    watch.stops_without_values();
                    n += 1;
                    program = moment(n, &mut random);
                    answered = answered.max(1);
                }
            }
            let context = format!("seed {seed}, step {step}");
            let mut look = |watch: &mut Watch| {
                watch.look();
                let Some(moment) = assert_one_moment(watch) else {
                    return;
                };
                assert!(moment >= shown, "{context}: {moment} after {shown}");
                shown = moment;
                let gone = left.iter().find(|(last, _)| *last >= moment);
                if let Some((_, at)) = gone {
                    assert!(watch.now - *at < ms(200), "{context}");
                }
            };
            look(&mut watch);
            // The session gives nothing that is older than what it gave before.
            let newest = watch.last().views.borrow().len() as u64;
            if !random.is_one_of(3) {
                answered += random.below(newest - answered + 1);
                watch.answers_to(answered, &program);
                look(&mut watch);
            }
        }
        watch.mouse_leaves();
        watch.stops(&program);
        watch.now += ms(1000);
        assert_eq!(assert_one_moment(&mut watch), Some(n), "seed {seed}");
        // As if it had always been so.
        let mut other = Watch::with_preferences(watch.app.debug_values().preferences());
        other.stops(&program);
        assert_eq!(other.variables(), watch.variables(), "seed {seed}");
        let drawn = |watch: &Watch| watch.app.debug_values().last_drawn().cloned();
        assert_eq!(drawn(&other), drawn(&watch), "seed {seed}");
    }
}

/// Everything that the user wants to see is there, and then an answer comes that was asked for when
/// they wanted something else. It brings neither that place nor that look back.
#[test]
fn an_answer_for_a_place_that_was_left_changes_nothing() {
    let program = program();
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let name_of_dp = |watch: &mut Watch| {
        watch.pointer(PointerKind::Down(MouseButton::Left), area.x + 2, area.y + 5);
    };
    let there: [fn(&mut Watch); 2] = [
        |watch| watch.undrawn([char('L'); 30]),
        |watch| watch.undrawn([char('H'); 60]),
    ];
    for is_place in [true, false] {
        // A click on a name selects it.
        watch.press(char(if is_place { '[' } else { ']' }));
        watch.stops(&program);
        let before = watch.variables();
        let mut views = Vec::new();
        for go in there {
            if is_place {
                go(&mut watch);
            } else {
                name_of_dp(&mut watch);
                watch.mouse_leaves();
            }
            watch.unanswered();
            watch.now += ms(5);
            watch.draw();
            views.push(watch.last().views.borrow().len() as u64);
        }
        assert!(views[0] < views[1], "both were asked for");
        let same = |lines: Vec<String>| {
            // The array that a key moved tells for a moment where it is.
            let lines = lines.into_iter().filter(|line| !line.starts_with("  a = "));
            lines.collect::<Vec<_>>()
        };
        for view in views {
            assert_eq!(watch.part("main", "a")[1].start, 0);
            assert_eq!(same(watch.variables()), same(before.clone()), "{view}");
            watch.answers_to(view, &program);
            watch.now += ms(5);
            watch.draw();
        }
        assert_eq!(watch.part("main", "a")[1].start, 0);
        watch.stops(&program);
        watch.now += ms(1000);
        assert_eq!(watch.variables(), before);
    }
}

/// The answers never have what is on the screen, as if each was for a question before the last one.
/// The stop before is gone after 0.2 seconds all the same, however often that begins anew.
#[test]
fn answers_that_do_not_fit_keep_nothing_longer() {
    let program = |n: u64| {
        let grid = |rows: u64| table((0..rows).map(|row| vec![row; 100]));
        Program::main([("n", number(n)), ("a", grid(150)), ("b", grid(6))])
    };
    for gap in [1, 15, 99] {
        let mut watch = Watch::with_variables(&program(1));
        let first = watch.last().views.borrow().len() as u64;
        watch.press_at(']', &program(1));
        watch.undrawn([char('J'); 60]);
        watch.undrawn([char('L'); 20]);
        let n = |watch: &mut Watch| {
            let line = watch.variables()[1].clone();
            line.strip_prefix("  n = ").unwrap().parse::<u64>().unwrap()
        };
        // What was asked for the start has nothing of the rows that the user wants. What is there is
        // old from now on.
        watch.unanswered();
        assert_eq!(n(&mut watch), 1);
        let mut since = watch.now;
        let mut last = 1;
        for stop in 2..60 {
            watch.goes_on();
            watch.now += ms(gap);
            watch.stops_without_values();
            let now = n(&mut watch);
            assert!(watch.now - since < ms(200) || now + 1 >= stop, "{gap} ms");
            watch.answers_to(first, &program(stop));
            let now = n(&mut watch);
            if now != last {
                (since, last) = (watch.now, now);
            }
            // Never one that was left more than 0.2 seconds ago.
            assert!(
                now == stop || (stop - now) * gap < 200 + gap,
                "{now} at {stop} after {gap} ms"
            );
        }
        // Without another stop: what is not there says so after that time.
        watch.now += ms(200);
        watch.look();
        let lines = watch.variables();
        assert!(lines[4].ends_with("Loading…"), "{lines:?}");
        assert_eq!(n(&mut watch), 59);
        watch.stops(&program(59));
        assert!(watch.variables()[4].starts_with("  120 ↑ … 120  120"));
    }
}

/// The program stands, and GDB does not answer: what was there says after 0.2 seconds that it is not
/// what the user wants to see. Whoever moves on meanwhile does not make that longer.
#[test]
fn a_place_that_does_not_come_says_so() {
    let program = program();
    let mut watch = Watch::with_variables(&program);
    let first = watch.variables();
    let is_loading = |watch: &mut Watch| {
        watch.look();
        watch.variables()[3] == "  a = Loading…"
    };
    watch.undrawn([char('L'); 20]);
    watch.unanswered();
    watch.draw();
    let asked = watch.last().views.borrow().len() as u64;
    for _ in 0..19 {
        watch.now += ms(10);
        watch.undrawn([char('L')]);
        watch.unanswered();
        let line = watch.variables()[3].clone();
        assert!(line.starts_with("  a = {0, 1, 2,"), "{line}");
    }
    watch.now += ms(9);
    assert!(!is_loading(&mut watch));
    watch.now += ms(1);
    assert!(is_loading(&mut watch));
    // The rest is there as before.
    assert_eq!(watch.variables()[4..], first[4..]);
    // The answer to an earlier question is nearer to it. Then the time begins again.
    let newest = watch.last().views.borrow().len() as u64;
    assert!(newest > asked + 5);
    watch.answers_to(newest - 5, &program);
    assert!(!is_loading(&mut watch));
    let near = watch.part("main", "a")[1].start;
    assert!(near > 100, "{near}");
    watch.now += ms(199);
    assert!(!is_loading(&mut watch));
    watch.now += ms(1);
    assert!(is_loading(&mut watch));
    // The same once more is no news.
    watch.answers_to(newest - 5, &program);
    assert!(is_loading(&mut watch));
    watch.stops(&program);
    assert!(watch.part("main", "a")[1].start > near);
}

/// What looks as in the beginning is always there, so nothing is asked for while the page is
/// scrolled, and also not at its ends.
#[test]
fn the_wheel_asks_for_nothing() {
    let program = many();
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let asked = |watch: &Watch| watch.last().views.borrow().len();
    let before = asked(&watch);
    for kind in [PointerKind::ScrollDown, PointerKind::ScrollUp] {
        while watch.pointer(kind, area.x, area.y) {
            watch.unanswered();
            let lines = watch.variables();
            assert!(!lines.iter().any(|line| line.contains("Loading…")));
            assert_one_page(&lines);
        }
        assert!(!watch.pointer(kind, area.x, area.y));
    }
    assert_eq!(asked(&watch), before);
}

/// Every row has its values.
#[track_caller]
fn assert_one_page(lines: &[String]) {
    for line in lines {
        if let Some((index, cells)) = line.split_once(['│', '↓', '↑']) {
            let row: u32 = index.trim().parse().unwrap();
            let expected = [0, 1, 2].map(|column| (row * 3 + column).to_string());
            assert_eq!(cells.split_whitespace().collect::<Vec<_>>(), expected);
        }
    }
}
