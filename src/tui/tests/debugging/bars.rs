//! What the mouse does with the arrays: their heights, their bars, the bar of the page, and the wheel.
//! What is asked for meanwhile, what is drawn, and what is left of it when the array is gone.

use super::variables::{assert_one_moment, ms};
use super::*;
use crate::tui::debug_values::ValuesPreferences;
use crate::tui::debug_values::layout::{Entry, PAGES};
use crate::tui::debug_values::program::{
    Program, Random, Whole, key as variable, number, row, table,
};
use ratatui::style::{Color, Modifier};
use std::ops::Range;

mod coming;
mod containers;
mod limits;
mod together;

const LEFT: MouseButton = MouseButton::Left;

/// Every value tells where it is, as in [`assert_one_moment`].
fn cells(rows: u64, columns: u64) -> Whole {
    let of = |row: u64| {
        (0..columns)
            .map(|at| 1_000_000 + row * 100 + at)
            .collect::<Vec<_>>()
    };
    table((0..rows).map(of))
}

fn line(length: u64) -> Whole {
    row((0..length).map(|at| 1_000_000 + at))
}

fn with_rows(b: u64, c: u64) -> Program {
    Program::main([
        ("n", number(0)),
        ("a", line(200)),
        ("b", cells(b, 100)),
        ("c", cells(c, 100)),
    ])
}

/// The same with values that are wide here and there, so that the columns differ from row to row.
fn uneven() -> Program {
    let value = |row: u64, at: u64| match (row * 7 + at * 3) % 9 {
        0 => 1_000_000_000 + row * 1000 + at,
        1 | 2 => row * 100 + at,
        rest => rest,
    };
    let grid = |length: fn(u64) -> u64| {
        table((0..300).map(|row| {
            (0..length(row))
                .map(|at| value(row, at))
                .collect::<Vec<_>>()
        }))
    };
    Program::main([
        ("n", number(0)),
        ("b", grid(|_| 60)),
        ("c", grid(|_| 60)),
        ("d", grid(|row| 20 + row % 37)),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bar {
    Values,
    Columns,
    Rows,
    Edge,
    Page,
}

const BARS: [(Bar, &str); 5] = [
    (Bar::Values, "a"),
    (Bar::Columns, "b"),
    (Bar::Rows, "b"),
    (Bar::Edge, "b"),
    (Bar::Page, ""),
];

impl Watch {
    #[track_caller]
    fn entry(&self, name: &str) -> Entry {
        let drawn = self.app.debug_values().last_drawn().unwrap();
        let entry = ["main", "solve", "other"]
            .iter()
            .find_map(|function| drawn.entry(&variable(function, name)));
        let entry = entry.unwrap_or_else(|| panic!("{name} is not on the screen"));
        entry.clone()
    }

    fn rows(&self, name: &str) -> Range<u64> {
        self.entry(name).rows.shown
    }

    fn columns(&self, name: &str) -> Range<u64> {
        self.entry(name).columns.shown
    }

    /// What the user chose until now.
    fn chosen(&self) -> ValuesPreferences {
        self.app.debug_values().preferences()
    }

    fn mouse(&mut self, kind: PointerKind, (x, y): (u16, u16)) -> bool {
        self.pointer(kind, x, y)
    }

    /// Where the mouse can take hold of it: the middle of the thumb, or the place of `b`.
    #[track_caller]
    fn thumb(&mut self, bar: Bar, name: &str) -> (u16, u16) {
        self.draw();
        let area = self.values_area().unwrap();
        if bar == Bar::Page {
            let places = area.top()..area.bottom();
            return self.middle(places.map(|y| (area.right(), y)), "█");
        }
        let entry = self.entry(name);
        let head = area.y + entry.head.expect("the name is on the screen") as u16;
        match bar {
            Bar::Values => (area.x + entry.bar.start as u16 + 4, head),
            Bar::Edge => {
                let edge = entry.edge.expect("the lower edge is on the screen");
                (area.x + 9, area.y + edge as u16)
            }
            Bar::Columns => {
                let places = entry.bar.map(|x| (area.x + x as u16, head));
                self.pointer(PointerKind::Move, area.x + 4, head);
                self.middle(places, "━")
            }
            Bar::Rows => {
                let places = entry.rail.map(|y| (area.right() - 2, area.y + y as u16));
                self.pointer(PointerKind::Move, area.x + 4, head);
                self.middle(places, "┃")
            }
            Bar::Page => unreachable!(),
        }
    }

    #[track_caller]
    fn middle(&mut self, places: impl Iterator<Item = (u16, u16)>, symbol: &str) -> (u16, u16) {
        let screen = self.draw();
        let is = |(x, y): &(u16, u16)| {
            screen[usize::from(*y)].chars().nth((*x).into()) == symbol.chars().next()
        };
        let found: Vec<_> = places.filter(is).collect();
        assert!(!found.is_empty(), "no {symbol}:\n{}", screen.join("\n"));
        found[found.len() / 2]
    }

    /// Presses on it and returns that place.
    #[track_caller]
    fn take(&mut self, bar: Bar, name: &str) -> (u16, u16) {
        let at = self.thumb(bar, name);
        assert!(self.mouse(PointerKind::Down(LEFT), at), "{bar:?}");
        at
    }

    /// Moves what is held, and GDB tells what is asked for.
    fn drag_to(&mut self, at: (u16, u16), program: &Program) {
        self.mouse(PointerKind::Drag(LEFT), at);
        self.stops(program);
    }

    fn let_go(&mut self, at: (u16, u16), program: &Program) {
        self.mouse(PointerKind::Up(LEFT), at);
        self.stops(program);
    }

    /// The whole way of one drag.
    fn pull(&mut self, bar: Bar, name: &str, (x, y): (i32, i32), program: &Program) {
        let from = self.take(bar, name);
        let to = (
            (i32::from(from.0) + x).max(0) as u16,
            (i32::from(from.1) + y).max(0) as u16,
        );
        self.drag_to(to, program);
        self.let_go(to, program);
    }

    /// A click on one of the buttons beside the name.
    fn push(&mut self, name: &str, button: fn(&Entry) -> Option<usize>, program: &Program) {
        self.draw();
        let (area, entry) = (self.values_area().unwrap(), self.entry(name));
        let x = area.x + button(&entry).expect("there is that button") as u16;
        let at = (x, area.y + entry.head.unwrap() as u16);
        assert!(self.mouse(PointerKind::Down(LEFT), at));
        self.stops(program);
        self.let_go(at, program);
    }

    fn expand(&mut self, name: &str, program: &Program) {
        self.push(name, |entry| entry.expand, program);
    }

    fn reset(&mut self, name: &str, program: &Program) {
        self.push(name, |entry| entry.reset, program);
    }

    /// The line of the screen on which this row is.
    #[track_caller]
    fn line_of(&self, name: &str, row: u64) -> usize {
        let entry = self.entry(name);
        assert!(entry.rows.shown.contains(&row), "{row}: {entry:?}");
        entry.rail.start + (row - entry.rows.shown.start) as usize
    }

    /// The wheel over a cell, and then GDB tells what is asked for.
    fn wheel(&mut self, kind: PointerKind, at: (u16, u16), program: &Program) {
        self.mouse(kind, at);
        self.stops(program);
    }

    /// The program runs to its next stop.
    fn step(&mut self, program: &Program) {
        self.goes_on();
        self.stops(program);
    }
}

/// A cell of the rows of an array.
fn within(watch: &Watch, name: &str) -> (u16, u16) {
    let (area, entry) = (watch.values_area().unwrap(), watch.entry(name));
    (area.x + 12, area.y + entry.rail.start as u16 + 1)
}

// ---------------------------------------------------------------------------------------------
// The height.

/// The edge is below the mouse. Only a double click brings the first height back.
#[test]
fn the_lower_edge_makes_an_array_as_high_as_the_user_wants() {
    let program = with_rows(100, 100);
    for name in ["b", "c"] {
        let mut watch = Watch::with_variables(&program);
        let area = watch.values_area().unwrap();
        let (x, from) = watch.take(Bar::Edge, name);
        let head = area.y + watch.entry(name).head.unwrap() as u16;
        for y in [from + 1, from + 2, from + 9, from + 3, from - 2, head] {
            watch.drag_to((x, y), &program);
            let entry = watch.entry(name);
            let rows = u64::from(y - head).saturating_sub(1).max(1);
            assert_eq!((entry.height, watch.rows(name)), (rows, 0..rows), "{name}");
            assert_eq!(
                entry.edge,
                Some(usize::from(head - area.y) + 1 + rows as usize)
            );
            assert_one_moment(&mut watch);
        }
        watch.drag_to((x, head + 8), &program);
        watch.let_go((x, head + 8), &program);
        assert_eq!(watch.rows(name), 0..7);
        // With one click it stays.
        let edge = watch.take(Bar::Edge, name);
        watch.let_go(edge, &program);
        assert_eq!(watch.rows(name), 0..7);
        // Too late for a second one, and then in time.
        watch.now += ms(501);
        watch.mouse(PointerKind::Down(LEFT), edge);
        watch.let_go(edge, &program);
        assert_eq!(watch.rows(name), 0..7);
        watch.now += ms(300);
        watch.mouse(PointerKind::Down(LEFT), edge);
        watch.let_go(edge, &program);
        assert_eq!(watch.rows(name), 0..5);
        assert_eq!(watch.entry(name).reset, None);
    }
}

/// Also of an array at the very bottom of the screen and of the page.
#[test]
fn the_last_line_of_the_screen_can_be_an_edge() {
    let program = with_rows(100, 100);
    let mut watch = Watch::with_variables(&program);
    let height = watch.values_area().unwrap().height;
    // The page is as high as the screen, and the edge of `c` is its last line.
    let end = watch.entry("c").edge.unwrap() as u16 + 1;
    watch.size.1 -= height - end;
    watch.stops(&program);
    let edge = watch.take(Bar::Edge, "c");
    assert_eq!(edge.1 + 1, watch.values_area().unwrap().bottom());
    // To the top and back.
    watch.drag_to((edge.0, edge.1 - 2), &program);
    assert_eq!(watch.rows("c"), 0..3);
    watch.let_go((edge.0, edge.1 - 2), &program);
    watch.pull(Bar::Edge, "c", (0, 1), &program);
    assert_eq!(watch.rows("c"), 0..4);
    for _ in 0..2 {
        let edge = watch.take(Bar::Edge, "c");
        watch.let_go(edge, &program);
    }
    assert_eq!(watch.rows("c"), 0..5);
}

/// At the end of the screen it goes on by itself, faster and faster, and stands still while there is
/// nothing to see.
#[test]
fn an_edge_at_the_end_of_the_screen_goes_on() {
    let program = with_rows(900, 3);
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let (x, _) = watch.take(Bar::Edge, "b");
    let bottom = area.bottom() - 1;
    watch.drag_to((x, bottom), &program);
    let asked = watch.asked();
    let mut heights = vec![watch.entry("b").height];
    let turn = |watch: &mut Watch| {
        watch.now += ms(20);
        watch.look();
        watch.stops(&program);
        assert_one_moment(watch);
        let entry = watch.entry("b");
        assert_eq!(entry.edge, Some(usize::from(area.height) - 1));
        entry.height
    };
    for _ in 0..100 {
        heights.push(turn(&mut watch));
    }
    assert!(heights.is_sorted(), "{heights:?}");
    let first = heights[50] - heights[0];
    let then = heights[100] - heights[50];
    assert!(first >= 10 && then >= 3 * first, "{heights:?}");
    // Not more than once for each quarter of a screen.
    let quarters = (heights[100] - heights[0]) / u64::from(area.height / 4) + 1;
    assert!((watch.asked() - asked) as u64 <= quarters);

    // Nothing is to see, for however long.
    watch.goes_on();
    watch.now += ms(500);
    watch.look();
    assert!(watch.variables()[0].contains("Running"));
    watch.now += ms(5000);
    watch.look();
    watch.stops(&program);
    let height = watch.entry("b").height;
    assert!(height <= heights[100] + 20, "{height} after {heights:?}");

    // A line that comes above it does not push the edge out of the screen.
    let more = Program::main([
        ("n", number(0)),
        ("a", line(200)),
        ("d", cells(9, 9)),
        ("b", cells(900, 100)),
        ("c", cells(3, 100)),
    ]);
    watch.step(&more);
    watch.now += ms(20);
    watch.look();
    watch.stops(&more);
    assert_eq!(watch.entry("b").edge, Some(usize::from(area.height) - 1));
    watch.step(&program);

    // Up to the last row. The mouse can go back a little, and to the other end.
    for _ in 0..400 {
        turn(&mut watch);
    }
    assert_eq!((watch.entry("b").height, watch.rows("b").end), (900, 900));
    watch.drag_to((x, bottom - 4), &program);
    assert_eq!(watch.entry("b").height, 896);
    watch.drag_to((x, area.y), &program);
    let mut last = watch.entry("b").height;
    for _ in 0..60 {
        watch.now += ms(20);
        watch.look();
        watch.stops(&program);
        let entry = watch.entry("b");
        assert!(entry.height <= last && entry.edge == Some(3), "{entry:?}");
        last = entry.height;
    }
    assert!(last < 880, "{last}");
    watch.let_go((x, area.y), &program);
    let asked = watch.asked();
    for _ in 0..20 {
        watch.now += ms(20);
        assert!(!watch.look());
    }
    assert_eq!((watch.entry("b").height, watch.asked()), (last, asked));
}

/// The table of the specification.
#[test]
fn a_height_is_the_most_that_an_array_gets() {
    type Change = fn(&mut Watch, &Program);
    let by_hand: Change = |watch, program| watch.pull(Bar::Edge, "b", (0, 10), program);
    let to_the_end: Change = |watch, program| {
        watch.pull(Bar::Edge, "b", (0, 10), program);
        assert_eq!(watch.rows("b"), 0..12);
    };
    let all: Change = |watch, program| watch.expand("b", program);
    let both: Change = |watch, program| {
        watch.pull(Bar::Edge, "b", (0, 10), program);
        // All rows are there already, and those that come are wanted as well.
        watch.expand("b", program);
        assert_eq!(watch.entry("b").expand, None);
    };
    for (rows, change, expected) in [
        (3, (|_, _| {}) as Change, 5),
        (30, by_hand, 15),
        (12, to_the_end, 12),
        (30, all, 1000),
        (12, both, 1000),
    ] {
        let mut watch = Watch::with_variables(&with_rows(rows, 2));
        assert_eq!(watch.rows("b"), 0..rows.min(5));
        change(&mut watch, &with_rows(rows, 2));
        watch.mouse_leaves();
        for (rows, height) in [
            (1000, expected),
            (3, 3),
            (0, 0),
            (1000, expected),
            (rows, rows.min(expected)),
        ] {
            watch.step(&with_rows(rows, 2));
            assert_eq!(watch.entry("b").height, height, "{rows} of {expected}");
            assert_one_moment(&mut watch);
        }
    }
}

/// `↕` and `↥`: what was in view stays there, and the name with the way back.
#[test]
fn the_buttons_keep_the_rows_that_are_in_view() {
    let program = with_rows(300, 300);
    for (from, steps) in [(0, 0), (147, 90), (295, 300)] {
        let mut watch = Watch::with_variables(&program);
        watch.press_at(']', &program);
        watch.press_at(']', &program);
        watch.now += GAP;
        watch.undrawn(vec![char('J'); steps]);
        watch.stops(&program);
        let rows = watch.rows("b");
        assert!(rows.start.abs_diff(from) < 40, "{rows:?}");
        let before = watch.line_of("b", rows.start);
        watch.expand("b", &program);
        let entry = watch.entry("b");
        assert_eq!((entry.height, entry.head), (300, Some(entry.head.unwrap())));
        assert_eq!((entry.expand, entry.reset.is_some()), (None, true));
        for row in rows.clone() {
            let now = watch.line_of("b", row);
            assert_eq!(now, before + (row - rows.start) as usize, "{row}");
        }
        // Its rail is there only if a part of the rows of the page is.
        assert_one_moment(&mut watch);
        let first = watch.rows("b").start;
        watch.reset("b", &program);
        let entry = watch.entry("b");
        assert_eq!((entry.height, entry.reset), (5, None));
        assert_eq!(watch.rows("b").start, first.min(295));
        assert!(entry.head.is_some());
    }
}

/// An array that is higher than the screen has its name, its bar, and its buttons at the top.
#[test]
fn the_name_stays_over_the_rows_of_a_high_array() {
    let program = with_rows(300, 300);
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    watch.expand("c", &program);
    watch.expand("b", &program);
    let at = (area.x + 9, area.bottom() - 3);
    for _ in 0..30 {
        watch.wheel(PointerKind::ScrollDown, at, &program);
    }
    let lines = watch.variables();
    let rows = watch.rows("b");
    assert!(lines[0].starts_with("  b  ") && lines[0].contains(&format!("rows {}–", rows.start)));
    assert!(
        lines[1]
            .trim_start()
            .starts_with(&format!("{} │", rows.start))
    );
    assert_eq!(watch.entry("b").head, Some(0));
    // It moves to the side from there.
    watch.pull(Bar::Columns, "b", (4, 0), &program);
    assert!(watch.columns("b").start > 5);
    assert_eq!(watch.rows("b"), rows);
    // It folds there, and opens as it was.
    let before = watch.variables();
    watch.mouse(PointerKind::Down(LEFT), (area.x + 2, area.y));
    watch.stops(&program);
    watch.mouse_leaves();
    assert_eq!(watch.variables()[0], "▶ b  300 × 100");
    assert!(watch.variables()[2].starts_with("  c"));
    watch.mouse(PointerKind::Down(LEFT), (area.x + 2, area.y));
    watch.stops(&program);
    watch.mouse(PointerKind::Up(LEFT), (area.x + 2, area.y));
    assert_eq!(watch.rows("b"), rows);
    watch.mouse(PointerKind::Move, (area.x + 3, area.y));
    assert_eq!(watch.variables()[1..], before[1..]);
    // The next array has its own name.
    while watch.entry("b").rows.shown.end < 300 {
        watch.wheel(PointerKind::ScrollDown, at, &program);
    }
    for _ in 0..12 {
        watch.wheel(PointerKind::ScrollDown, at, &program);
    }
    watch.mouse_leaves();
    assert!(
        watch.variables()[0].starts_with("  c"),
        "{:?}",
        watch.variables()
    );
}

// ---------------------------------------------------------------------------------------------
// The bars.

/// What is below the mouse shows how it moves, and nothing moves for that.
#[test]
fn the_mouse_alone_moves_nothing() {
    let program = with_rows(100, 30);
    let mut watch = Watch::with_variables(&program);
    watch.pull(Bar::Edge, "b", (0, 5), &program);
    watch.pull(Bar::Rows, "b", (0, 1), &program);
    watch.pull(Bar::Columns, "b", (3, 0), &program);
    watch.now += GAP;
    watch.mouse_leaves();
    watch.stops(&program);
    let area = watch.values_area().unwrap();
    let plain = watch.variables();
    assert!(plain.iter().all(|line| !line.contains(['▼', '━', '┃'])));
    let (chosen, asked) = (watch.chosen(), watch.asked());
    let parts = |watch: &Watch| {
        ["a", "b", "c"].map(|name| {
            let entry = watch.entry(name);
            let widths = entry.widths.clone();
            (entry.lines, entry.rows, entry.columns, widths)
        })
    };
    let before = parts(&watch);
    let mut signs = 0;
    for y in area.top()..area.bottom() {
        for x in (area.x..=area.right()).step_by(3).chain([area.right() - 1]) {
            watch.mouse(PointerKind::Move, (x, y));
            let lines = watch.variables();
            for (at, (line, plain)) in lines.iter().zip(&plain).enumerate() {
                let entry = watch.entry("a");
                if entry.head == Some(at) && line.contains(" / 200") {
                    assert!(line.starts_with("▼ a = {1000000, "), "{line}");
                    signs += 1;
                    continue;
                }
                // Only what was empty, and the range that has no other place, can be something else.
                for (now, then) in line.chars().zip(plain.chars()) {
                    let is_same = now == then || then == ' ' && "▼↕↥━─┃│".contains(now);
                    let is_range = plain.contains(" rows ") || line.contains(" rows ");
                    assert!(is_same || is_range, "{line}\n{plain}");
                }
            }
            assert_eq!(parts(&watch), before);
            assert!(!watch.look(), "it is drawn once");
        }
    }
    assert!(signs > 0);
    assert_eq!((watch.chosen(), watch.asked()), (chosen, asked));
    watch.mouse_leaves();
    assert_eq!(watch.variables(), plain);
}

/// Every bar goes to both ends with one drag, and in all places the numbers are those of the values.
#[test]
fn every_bar_goes_to_both_ends() {
    let program = with_rows(700, 300);
    let place = |watch: &Watch, bar: Bar, name: &str| match bar {
        Bar::Values | Bar::Columns => watch.columns(name),
        Bar::Rows => watch.rows(name),
        Bar::Page | Bar::Edge => {
            let drawn = watch.app.debug_values().last_drawn().unwrap();
            let scroll = drawn.scroll() as u64;
            scroll..scroll
        }
    };
    for (bar, name) in BARS.into_iter().filter(|(bar, _)| *bar != Bar::Edge) {
        let mut watch = Watch::with_variables(&program);
        if bar == Bar::Page {
            watch.expand("b", &program);
        }
        let area = watch.values_area().unwrap();
        let far = (area.right() + 30, area.bottom() + 30);
        let total = match bar {
            Bar::Values => 200,
            Bar::Columns => 100,
            Bar::Rows => 700,
            _ => watch.app.debug_values().last_drawn().unwrap().max_scroll() as u64,
        };
        let from = watch.take(bar, name);
        let start = place(&watch, bar, name);
        assert_eq!(start.start, 0);
        let mut last = 0;
        let steps = 12;
        for step in 1..=steps {
            let to = |from: u16, far: u16| from + (far - from) * step / steps;
            watch.drag_to((to(from.0, far.0), to(from.1, far.1)), &program);
            assert_one_moment(&mut watch);
            let now = place(&watch, bar, name).start;
            assert!(now >= last, "{bar:?}: {now} after {last}");
            last = now;
        }
        assert_eq!(place(&watch, bar, name).end, total, "{bar:?}");
        // Back to where it was, and to the start.
        watch.drag_to(from, &program);
        assert_eq!(place(&watch, bar, name), start, "{bar:?}");
        watch.drag_to(far, &program);
        assert_eq!(place(&watch, bar, name).end, total, "{bar:?}");
        watch.let_go(far, &program);
        assert_eq!(place(&watch, bar, name).end, total, "{bar:?}");
        let end = watch.take(bar, name);
        watch.drag_to((0, 0), &program);
        assert_eq!(place(&watch, bar, name).start, 0, "{bar:?} from {end:?}");
        watch.let_go((0, 0), &program);
        assert_eq!(place(&watch, bar, name).start, 0, "{bar:?}");
    }
}

/// The rail is only one column wide, so the ones beside it count as well.
#[test]
fn a_rail_can_be_taken_right_beside_it() {
    let program = with_rows(300, 300);
    for beside in 0..5 {
        let mut watch = Watch::with_variables(&program);
        let (rail, y) = watch.thumb(Bar::Rows, "b");
        let x = rail + 1 - beside;
        watch.mouse(PointerKind::Down(LEFT), (x, y));
        watch.drag_to((x, y + 9), &program);
        assert_eq!(watch.rows("b").start > 0, beside <= 2, "{beside}");
    }
}

/// Between two of its ends every row and every element can be brought to the screen: the clicks
/// beside a thumb leave nothing out.
#[test]
fn a_click_beside_a_thumb_goes_on_by_one_screen() {
    // The last values are much wider than the others.
    let values = |row: u64| {
        (0..90)
            .map(|at| {
                if at > 80 {
                    1_000_000_000_000 + at
                } else {
                    row * 100 + at
                }
            })
            .collect::<Vec<_>>()
    };
    let program = Program::main([
        ("n", number(0)),
        ("a", line(20)),
        ("b", table((0..60).map(values))),
    ]);
    let mut watch = Watch::with_variables(&program);
    let part = |watch: &Watch, bar| match bar {
        Bar::Rows => watch.entry("b").rows,
        _ => watch.entry("b").columns,
    };
    for bar in [Bar::Columns, Bar::Rows] {
        for is_forward in [true, false] {
            for step in 0.. {
                assert!(step < 60, "{bar:?} never comes to its end");
                let before = part(&watch, bar);
                let (area, entry) = (watch.values_area().unwrap(), watch.entry("b"));
                let end = |range: &Range<usize>| {
                    if is_forward {
                        range.end - 1
                    } else {
                        range.start
                    }
                };
                let at = if bar == Bar::Rows {
                    (area.right() - 2, area.y + end(&entry.rail) as u16)
                } else {
                    let y = area.y + entry.head.unwrap() as u16;
                    (area.x + end(&entry.bar) as u16, y)
                };
                watch.mouse(PointerKind::Down(LEFT), at);
                watch.stops(&program);
                watch.let_go(at, &program);
                watch.now += GAP;
                watch.stops(&program);
                let now = part(&watch, bar);
                if now == before {
                    break;
                }
                // Nothing is left out, and something new is there.
                if is_forward {
                    assert!(now.shown.end > before.shown.end, "{bar:?}: {now:?}");
                    assert!(now.shown.start <= before.shown.end, "{bar:?}: {now:?}");
                } else {
                    assert!(now.shown.start < before.shown.start, "{bar:?}: {now:?}");
                    assert!(now.shown.end >= before.shown.start, "{bar:?}: {now:?}");
                }
            }
            let now = part(&watch, bar);
            if is_forward {
                assert_eq!(now.shown.end, now.total);
                // One drag goes there as well, however wide the last ones are.
                watch.pull(bar, "b", (-90, -90), &program);
                assert_eq!(part(&watch, bar).shown.start, 0);
                watch.pull(bar, "b", (90, 90), &program);
                assert_eq!(part(&watch, bar), now);
            } else {
                assert_eq!(now.shown.start, 0);
            }
        }
    }
}

/// The rail of an array that has more rows on the page than fit: the page moves only by what is
/// missing, and the rail is on the screen at every place.
#[test]
fn a_rail_moves_the_page_only_for_rows_that_are_not_there() {
    let program = with_rows(600, 300);
    let mut watch = Watch::with_variables(&program);
    // 60 rows, with the wheel in the middle of them.
    let edge = watch.take(Bar::Edge, "b");
    let bottom = watch.values_area().unwrap().bottom() - 1;
    watch.drag_to((edge.0, bottom), &program);
    while watch.entry("b").height < 60 {
        watch.now += ms(20);
        watch.look();
        watch.stops(&program);
    }
    watch.let_go((edge.0, bottom), &program);
    let scroll = |watch: &Watch| {
        let drawn = watch.app.debug_values().last_drawn().unwrap();
        drawn.scroll()
    };
    let height = watch.entry("b").height;
    let start = scroll(&watch);
    let from = watch.take(Bar::Rows, "b");
    let area = watch.values_area().unwrap();
    let mut moved = 0;
    for y in (from.1..area.bottom()).chain((area.y..area.bottom()).rev()) {
        let (before, rows) = (scroll(&watch), watch.rows("b"));
        watch.drag_to((from.0, y), &program);
        assert_one_moment(&mut watch);
        let entry = watch.entry("b");
        assert_eq!(entry.height, height);
        assert!(!entry.rail.is_empty() && entry.rail.end <= area.height.into());
        // The first row on the page changes as long as it can.
        let now = watch.rows("b");
        let by = scroll(&watch).abs_diff(before) as u64;
        assert!(by <= now.start.abs_diff(rows.start), "{by} for {now:?}");
        if now.start < 600 - height && now.start > 60 {
            assert_eq!(scroll(&watch), start, "{now:?}");
        } else {
            moved += by;
        }
    }
    assert!(moved > 0);
    watch.let_go((from.0, area.y), &program);
    assert_eq!(watch.rows("b").start, 0);
}

/// Whatever is done with one array, the others look as before.
#[test]
fn only_the_array_that_is_moved_changes() {
    let program = Program::main([
        ("n", number(0)),
        ("a", line(200)),
        ("b", cells(300, 100)),
        ("c", cells(300, 100)),
        ("e", line(200)),
    ]);
    let mut watch = Watch::with_variables(&program);
    for name in ["c", "e"] {
        watch.press_at(']', &program);
        if name == "c" {
            watch.press_at(']', &program);
            watch.press_at(']', &program);
        }
        watch.press_at('L', &program);
        watch.press_at('L', &program);
    }
    watch.now += GAP;
    watch.stops(&program);
    // What was above the screen or below it is not there.
    let of = |watch: &Watch, name: &str| {
        let drawn = watch.app.debug_values().last_drawn().unwrap();
        let entry = drawn.entry(&variable("main", name))?;
        let Entry { rows, columns, .. } = entry.clone();
        Some((rows, columns, entry.height, entry.widths.clone()))
    };
    let before = ["c", "e"].map(|name| of(&watch, name));
    assert!(before.iter().flatten().all(|it| it.1.shown.start > 0));
    let changes: [fn(&mut Watch, &Program); 8] = [
        |watch, program| watch.pull(Bar::Values, "a", (9, 0), program),
        |watch, program| watch.pull(Bar::Columns, "b", (9, 0), program),
        |watch, program| watch.pull(Bar::Rows, "b", (0, 4), program),
        |watch, program| watch.pull(Bar::Edge, "b", (0, 4), program),
        |watch, program| watch.expand("b", program),
        |watch, program| watch.reset("b", program),
        |watch, program| {
            let at = watch.thumb(Bar::Rows, "b");
            watch.wheel(PointerKind::ScrollDown, at, program);
        },
        |watch, program| {
            let area = watch.values_area().unwrap();
            let y = area.y + watch.entry("b").head.unwrap() as u16;
            for _ in 0..2 {
                watch.mouse(PointerKind::Down(LEFT), (area.x + 2, y));
                watch.let_go((area.x + 2, y), program);
            }
        },
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let b = (of(&watch, "a"), of(&watch, "b"));
        change(&mut watch, &program);
        if index != 4 {
            // Otherwise all rows of `b` are above them.
            assert_eq!(["c", "e"].map(|name| of(&watch, name)), before, "{index}");
            let is_same = (of(&watch, "a"), of(&watch, "b")) == b;
            assert_eq!(is_same, index == 7, "{index}");
        }
    }
}

/// How the thumb of the values looks. The colour is only for a terminal that is known to show it.
#[test]
fn the_values_of_a_line_have_a_line_below_them() {
    let program = with_rows(10, 10);
    let mut watch = Watch::with_variables(&program);
    for has_colors in [false, true] {
        (watch.app.debug_values_mut()).set_underline_colors(has_colors);
        let at = watch.thumb(Bar::Values, "a");
        let mut styles = Vec::new();
        for kind in [
            PointerKind::Move,
            PointerKind::Down(LEFT),
            PointerKind::Drag(LEFT),
        ] {
            watch.mouse(
                kind,
                (at.0 + u16::from(kind == PointerKind::Drag(LEFT)) * 20, at.1),
            );
            watch.stops(&program);
            styles.push(watch.underlined(at.1));
        }
        watch.let_go((at.0 + 20, at.1), &program);
        watch.pull(Bar::Values, "a", (-40, 0), &program);
        let length = watch.entry("a").bar.len();
        for (index, line) in styles.iter().enumerate() {
            let bright = if index == 0 {
                Color::Cyan
            } else {
                Color::LightCyan
            };
            let of = |color| line.iter().filter(|(_, it)| *it == color).count();
            let thumb = if has_colors {
                assert_eq!(of(bright) + of(Color::DarkGray), length);
                of(bright)
            } else {
                assert_eq!(of(Color::Reset), line.len());
                line.len()
            };
            assert!((3..length / 2).contains(&thumb), "{line:?}");
        }
        // While it is held, the thumb is where the user goes to.
        assert_ne!(styles[1], styles[2]);
        // A key shows it as well, for a second.
        watch.now += GAP;
        watch.mouse_leaves();
        assert!(watch.underlined(at.1).is_empty());
        watch.press_at('[', &program);
        watch.press_at('[', &program);
        watch.press_at('L', &program);
        assert!(!watch.underlined(at.1).is_empty());
        watch.now += ms(1000);
        watch.look();
        assert!(watch.underlined(at.1).is_empty());
        watch.press_at('H', &program);
        watch.now += ms(1000);
        watch.look();
    }
}

impl Watch {
    /// Where this line of the screen is underlined, and in which colour.
    fn underlined(&mut self, y: u16) -> Vec<(u16, Color)> {
        self.draw();
        let area = self.values_area().unwrap();
        let mut terminal = Terminal::new(TestBackend::new(self.size.0, self.size.1)).unwrap();
        let draw = |frame: &mut ratatui::Frame<'_>| {
            view::render(frame, &self.app, &mut self.layout);
        };
        terminal.draw(draw).unwrap();
        let buffer = terminal.backend().buffer();
        (area.x..area.right())
            .map(|x| (x, &buffer[(x, y)]))
            .filter(|(_, cell)| cell.modifier.contains(Modifier::UNDERLINED))
            .map(|(x, cell)| (x, cell.underline_color))
            .collect()
    }
}

/// The numbers are those of the values also before those come to which the mouse has gone.
#[test]
fn a_far_drag_never_tells_of_what_is_not_there() {
    let program = with_rows(700, 300);
    for (bar, name) in BARS.into_iter().filter(|(bar, _)| *bar != Bar::Page) {
        let mut watch = Watch::with_variables(&program);
        let from = watch.take(bar, name);
        let before = [watch.rows(name), watch.columns(name)];
        let area = watch.values_area().unwrap();
        let mut numbers = Vec::new();
        for step in 1..=20 {
            let at = (from.0 + step, (from.1 + step).min(area.bottom() - 2));
            watch.mouse(PointerKind::Drag(LEFT), at);
            watch.unanswered();
            watch.now += ms(25);
            watch.look();
            // A picture of one answer, or places that say that nothing is there yet.
            assert_one_moment(&mut watch);
            let lines = watch.variables();
            let is_late = lines.iter().any(|line| line.contains("Loading…"));
            let now = [watch.rows(name), watch.columns(name)];
            if step < 8 {
                assert!(!is_late, "{bar:?}: {lines:?}");
            }
            if !is_late && bar != Bar::Edge {
                numbers.push(now);
            }
        }
        assert!(numbers.len() >= 7 || bar == Bar::Edge, "{bar:?}");
        watch.stops(&program);
        assert_one_moment(&mut watch);
        assert_ne!([watch.rows(name), watch.columns(name)], before, "{bar:?}");
    }
}

// ---------------------------------------------------------------------------------------------
// Many reports, and what is asked for.

/// Reports between two drawings make no lines, and in the end only the last one counts.
#[test]
fn many_reports_make_no_lines() {
    let program = Program::main([
        ("n", number(0)),
        ("a", line(1000)),
        (
            "b",
            table((0..1000).map(|row| (0..1000).map(|at| row + at).collect())),
        ),
    ]);
    for (bar, name) in BARS {
        let mut watch = Watch::with_variables(&program);
        if bar == Bar::Page {
            watch.expand("b", &program);
        }
        let from = watch.take(bar, name);
        watch.stops(&program);
        let area = watch.values_area().unwrap();
        let events: Vec<_> = (0..256)
            .map(|step| {
                let at = (from.0 + step % 30, from.1 + step % (area.bottom() - from.1));
                watch.at(at.0, at.1, PointerKind::Drag(LEFT))
            })
            .collect();
        let (pages, asked) = (PAGES.get(), watch.asked());
        watch.handle(events, false);
        assert_eq!(PAGES.get(), pages, "{bar:?}");
        assert_eq!(watch.asked(), asked, "{bar:?}");
        watch.draw();
        assert_eq!(PAGES.get(), pages + 1, "{bar:?}");
        // The same for a wheel that goes on.
        watch.let_go(from, &program);
        let at = (area.right() - 2, area.y + 6);
        let kind = PointerKind::ScrollDown;
        let events: Vec<_> = (0..256).map(|_| watch.at(at.0, at.1, kind)).collect();
        watch.wheel(kind, at, &program);
        let pages = PAGES.get();
        watch.handle(events, true);
        assert_eq!(PAGES.get(), pages, "{bar:?}");
    }
}

/// A drag depends on where it began and where the mouse is, and not on the way.
#[test]
fn reports_that_are_missing_change_nothing() {
    let program = with_rows(700, 300);
    for seed in 0..12 {
        for (bar, name) in BARS {
            let mut random = Random(seed);
            let path: Vec<_> = {
                let watch = Watch::with_variables(&program);
                let area = watch.values_area().unwrap();
                let (width, height) = (u64::from(area.width), u64::from(area.height));
                (0..8)
                    .map(|_| {
                        let x = area.x + random.below(width) as u16;
                        // Not at the ends of the screen, where an edge goes on by itself.
                        (x, area.y + 3 + random.below(height - 5) as u16)
                    })
                    .collect()
            };
            let end = |is_all: bool, random: &mut Random| {
                let mut watch = Watch::with_variables(&program);
                if bar == Bar::Page {
                    watch.expand("b", &program);
                }
                watch.take(bar, name);
                for at in &path[if is_all { 0 } else { path.len() - 1 }..] {
                    watch.mouse(PointerKind::Drag(LEFT), *at);
                    if random.is_one_of(2) {
                        watch.stops(&program);
                    }
                }
                let last = path[path.len() - 1];
                watch.let_go(last, &program);
                (watch.variables(), watch.chosen())
            };
            let (all, one) = (end(true, &mut random), end(false, &mut random));
            assert_eq!(all, one, "{bar:?} along {path:?}");
        }
    }
}

/// Within the screen the height is asked for once, and moves that change nothing never are.
#[test]
fn little_is_asked_for_while_something_moves() {
    let program = with_rows(700, 300);
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let asked = watch.asked();
    let from = watch.take(Bar::Edge, "b");
    for y in (from.1..area.bottom() - 1).chain((area.y + 9..area.bottom() - 1).rev()) {
        watch.drag_to((from.0, y), &program);
        // Within one line of the screen.
        let (now, pages) = (watch.asked(), PAGES.get());
        assert!(!watch.mouse(PointerKind::Drag(LEFT), (from.0 + 3, y)));
        assert_eq!((watch.asked(), PAGES.get()), (now, pages));
    }
    watch.let_go((from.0, area.y + 9), &program);
    assert!(watch.asked() - asked <= 2, "{}", watch.asked() - asked);

    // The page, and the rows of an array: once for each quarter of the screen.
    watch.expand("b", &program);
    let quarter = u64::from(area.height) / 4;
    let at = (area.x + 9, area.y + 12);
    let (asked, rows) = (watch.asked(), watch.rows("b"));
    for _ in 0..50 {
        watch.wheel(PointerKind::ScrollDown, at, &program);
    }
    let lines = watch.rows("b").start - rows.start;
    assert!(lines > 100);
    assert!((watch.asked() - asked) as u64 <= lines / quarter + 1);

    // An array that gets longer and shorter asks for nothing.
    let asked = watch.asked();
    for rows in [700, 650, 701, 900, 640, 700] {
        watch.step(&with_rows(rows, 300));
        assert_one_moment(&mut watch);
    }
    assert_eq!(watch.asked(), asked);
}

/// The program goes back and forth between two functions, and the user looks into the middle of a high
/// array of each. Nothing new has to be asked for then, and nothing old stays on the screen.
#[test]
fn two_functions_in_turn_need_no_new_question() {
    let of = |name, n: u64| {
        let (n, rows) = (n % 90, |row: u64| {
            (0..80).map(|at| row * 100 + at).collect::<Vec<_>>()
        });
        let grid = table((0..300).map(rows).map(move |row| {
            let of = |place: u64| (n + 10) * 100_000 + place;
            row.into_iter().map(of).collect::<Vec<_>>()
        }));
        Program::main([("n", number(n))]).called(name, [("g", grid)])
    };
    let mut watch = Watch::with_variables(&of("solve", 0));
    for (n, name) in [(1, "solve"), (2, "other")] {
        let program = of(name, n);
        watch.step(&program);
        watch.expand("g", &program);
        watch.pull(Bar::Page, "", (0, 9), &program);
        assert!(watch.rows("g").start > 50, "{name}");
    }
    watch.mouse_leaves();
    let g = |watch: &Watch, name| {
        let drawn = watch.app.debug_values().last_drawn().unwrap();
        drawn
            .entry(&variable(name, "g"))
            .unwrap()
            .rows
            .shown
            .clone()
    };
    let mut places = std::collections::BTreeMap::new();
    let mut asked = 0;
    for n in 3..60 {
        let name = if n % 2 == 1 { "solve" } else { "other" };
        let program = of(name, n);
        watch.goes_on();
        watch.now += ms(5);
        watch.look();
        watch.stops_without_values();
        watch.draw();
        watch.now += ms(5);
        // The answer to the newest question, however many there were before.
        watch.answers(&program);
        watch.draw();
        if n == 6 {
            asked = watch.asked();
        }
        if n > 6 {
            assert_eq!(assert_one_moment(&mut watch), Some(n), "at once");
            let place = places.entry(name).or_insert_with(|| g(&watch, name));
            assert_eq!(g(&watch, name), *place, "{name}");
        }
    }
    assert_eq!(watch.asked(), asked);
}

// ---------------------------------------------------------------------------------------------
// The width of the columns.

/// Checks that no column got narrower and that the first one is the same, since the last look.
struct Look {
    name: &'static str,
    first: u64,
    widths: std::collections::BTreeMap<u64, usize>,
}

impl Look {
    fn at(watch: &Watch, name: &'static str) -> Self {
        let entry = watch.entry(name);
        Self {
            name,
            first: entry.columns.shown.start,
            widths: entry.widths.columns,
        }
    }

    #[track_caller]
    fn is_not_narrower(&mut self, watch: &Watch) {
        let now = Self::at(watch, self.name);
        assert_eq!(now.first, self.first, "{}", self.name);
        for (column, width) in now.widths {
            let known = self.widths.entry(column).or_insert(width);
            assert!(width >= *known, "{} {column}: {width} < {known}", self.name);
            *known = width;
        }
    }

    fn total(watch: &Watch, name: &str) -> usize {
        watch.entry(name).widths.columns.values().take(3).sum()
    }
}

/// At the start, in the middle, and at the last elements, also with rows of other lengths.
#[test]
fn columns_get_only_wider_while_rows_move() {
    let program = uneven();
    for name in ["b", "d"] {
        for to_the_side in [0, 9, 100] {
            for bar in [Bar::Rows, Bar::Edge] {
                let mut watch = Watch::with_variables(&program);
                watch.press_at(']', &program);
                if name == "d" {
                    watch.press_at(']', &program);
                    watch.press_at(']', &program);
                }
                watch.undrawn(vec![char('L'); to_the_side]);
                watch.stops(&program);
                watch.now += GAP;
                watch.stops(&program);
                let mut look = Look::at(&watch, name);
                let first = look.first;
                assert_eq!(first == 0, to_the_side == 0);
                let from = watch.take(bar, name);
                watch.stops(&program);
                let area = watch.values_area().unwrap();
                for y in (from.1..area.bottom()).chain((area.y + 4..area.bottom()).rev()) {
                    watch.now += ms(20);
                    watch.drag_to((from.0, y), &program);
                    look.is_not_narrower(&watch);
                }
                let last = (from.0, area.y + 4);
                watch.let_go(last, &program);
                // As narrow as what is there, and still from the same column on.
                let entry = watch.entry(name);
                assert_eq!(entry.columns.shown.start, first, "{bar:?} {name}");
                let widths = entry.widths.columns.clone();
                watch.now += GAP;
                watch.stops(&program);
                assert_eq!(watch.entry(name).widths.columns, widths, "once");
                // The next step moves nothing, too.
                watch.step(&program);
                assert_eq!(watch.columns(name).start, first);
            }
        }
    }
}

/// The wheel and the keys count as still 0.4 seconds after the last one.
#[test]
fn columns_get_narrow_once_when_the_wheel_stands_still() {
    let program = uneven();
    for is_key in [false, true] {
        for to_the_side in [0, 100] {
            let mut watch = Watch::with_variables(&program);
            watch.press_at(']', &program);
            watch.undrawn(vec![char('L'); to_the_side]);
            watch.stops(&program);
            watch.now += GAP;
            watch.stops(&program);
            let mut look = Look::at(&watch, "b");
            let first = look.first;
            let at = watch.thumb(Bar::Rows, "b");
            for _ in 0..12 {
                watch.now += ms(390);
                watch.look();
                if is_key {
                    watch.input([char('J')]);
                } else {
                    watch.mouse(PointerKind::ScrollDown, at);
                }
                watch.stops(&program);
                look.is_not_narrower(&watch);
            }
            watch.now += ms(390);
            assert!(!watch.look(), "nothing changes before its time");
            look.is_not_narrower(&watch);
            let wide = Look::total(&watch, "b");
            watch.now += ms(20);
            assert!(watch.look());
            watch.stops(&program);
            assert!(Look::total(&watch, "b") < wide, "{is_key}");
            assert_eq!(watch.columns("b").start, first);
            let drawn = watch.variables();
            watch.now += GAP;
            assert!(!watch.look());
            assert_eq!(watch.variables(), drawn);
        }
    }
}

/// `b` gets narrow while `c` still moves. That changes nothing of `c`, and the wheel is still for it.
#[test]
fn every_array_has_a_clock_of_its_own() {
    let program = uneven();
    let mut watch = Watch::with_variables(&program);
    let [b, c] = ["b", "c"].map(|name| {
        let (area, entry) = (watch.values_area().unwrap(), watch.entry(name));
        (area.right() - 2, area.y + entry.rail.start as u16 + 2)
    });
    let down = PointerKind::ScrollDown;
    for _ in 0..8 {
        watch.now += ms(60);
        watch.wheel(down, b, &program);
    }
    let wide = Look::total(&watch, "b");
    let rows = watch.rows("b");
    // More than what makes another array the target, and less than what makes `b` narrow.
    watch.now += ms(300);
    watch.mouse(PointerKind::Move, c);
    watch.wheel(down, c, &program);
    let mut look = Look::at(&watch, "c");
    let mut last = watch.rows("c").start;
    assert_eq!((last, watch.rows("b")), (3, rows.clone()));
    let mut narrow = 0;
    for step in 0..8 {
        watch.now += ms(60);
        watch.look();
        let before = watch.entry("c");
        if Look::total(&watch, "b") < wide {
            narrow += 1;
        }
        // The mouse can be elsewhere by now. The wheel turns what it turned.
        watch.wheel(down, if step % 2 == 0 { c } else { b }, &program);
        look.is_not_narrower(&watch);
        let now = watch.rows("c").start;
        assert_eq!((now, watch.rows("b")), (last + 3, rows.clone()));
        assert_eq!(before.columns.shown.start, watch.columns("c").start);
        last = now;
    }
    assert!((5..8).contains(&narrow), "{narrow}");
}

/// Without a move up or down the columns are as wide as their values at each step, as ever.
#[test]
fn a_step_makes_the_columns_as_wide_as_the_values() {
    let of = |value: u64| {
        let values = move |row: u64| (0..60).map(|at| value + row + at).collect::<Vec<_>>();
        Program::main([("b", table((0..90).map(values)))])
    };
    let mut watch = Watch::with_variables(&of(0));
    let narrow = watch.entry("b").widths;
    watch.step(&of(1_000_000));
    let wide = watch.entry("b").widths;
    assert!(wide.columns[&0] == 7 && narrow.columns[&0] == 1);
    watch.step(&of(0));
    assert_eq!(watch.entry("b").widths, narrow);
    // Also while the wheel turns another array of the page, once that is over.
    let at = watch.thumb(Bar::Rows, "b");
    watch.wheel(PointerKind::ScrollDown, at, &of(0));
    watch.step(&of(1_000_000));
    watch.step(&of(0));
    assert_eq!(watch.entry("b").widths.columns[&0], 7);
    watch.now += ms(400);
    watch.look();
    watch.stops(&of(0));
    assert_eq!(watch.entry("b").widths.columns[&0], 1);
}

/// The place that the user chose comes back once the array is long enough again, also after its rows
/// moved: a shorter one only has no room for it.
#[test]
fn a_short_array_does_not_change_the_place() {
    let of = |rows: u64, columns: u64| {
        Program::main([
            ("n", number(0)),
            ("a", line(200)),
            ("b", cells(rows, columns)),
        ])
    };
    let program = of(300, 100);
    for is_moved in [false, true] {
        for to_the_side in [20, 200] {
            let mut watch = Watch::with_variables(&program);
            watch.press_at(']', &program);
            watch.press_at(']', &program);
            watch.now += GAP;
            watch.undrawn(vec![char('L'); to_the_side]);
            watch.stops(&program);
            if is_moved {
                watch.pull(Bar::Rows, "b", (0, 9), &program);
            }
            watch.now += GAP;
            watch.mouse_leaves();
            watch.stops(&program);
            let before = watch.variables();
            for (rows, columns) in [(300, 9), (2, 100), (0, 0), (300, 3), (4, 45)] {
                watch.step(&of(rows, columns));
                assert_one_moment(&mut watch);
                watch.step(&program);
                assert_eq!(watch.variables(), before, "after {rows} x {columns}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What is held is gone.

fn in_solve(name: &'static str, g: Whole, block: &'static str) -> Program {
    let mut program = with_rows(6, 3).called(name, [("h", line(200)), ("g", g)]);
    program.block = block;
    program
}

const HELD: [(Bar, &str); 5] = [
    (Bar::Values, "h"),
    (Bar::Columns, "g"),
    (Bar::Rows, "g"),
    (Bar::Edge, "g"),
    // At the end of the screen, where it goes on by itself.
    (Bar::Edge, "g"),
];

/// Nothing takes its place: neither the array that is there then nor the same one when it comes back.
#[test]
fn nothing_moves_when_what_is_held_is_gone() {
    type End = fn(&mut Watch);
    let now = |name, g, block| in_solve(name, g, block);
    let ends: [(&str, End, Program); 7] = [
        ("another function", |_| {}, now("other", cells(300, 90), "")),
        ("main", |_| {}, with_rows(300, 300)),
        ("another block", |_| {}, now("solve", cells(300, 90), "1")),
        ("empty", |_| {}, {
            let empty = Program::default().called("solve", [("h", line(0)), ("g", cells(0, 0))]);
            let mut program = with_rows(6, 3);
            program.functions.insert(0, empty.functions[0].clone());
            program
        }),
        ("unreadable", |_| {}, {
            let values = [("h", Whole::Unreadable), ("g", Whole::Unreadable)];
            with_rows(6, 3).called("solve", values)
        }),
        (
            "debugged anew",
            |watch| {
                watch.press(char('D'));
                watch.ended();
                watch.runs();
            },
            now("solve", cells(300, 90), ""),
        ),
        (
            "over",
            |watch| {
                watch.last().complete(EndKind::Finished);
                watch.turn();
                watch.draw();
                watch.press(char('D'));
                watch.turn();
                watch.runs();
            },
            now("solve", cells(300, 90), ""),
        ),
    ];
    let program = in_solve("solve", cells(300, 90), "");
    for (name, end, next) in &ends {
        for (index, (bar, array)) in HELD.into_iter().enumerate() {
            for how in ["up", "no button", "a new press"] {
                let context = format!("{name}, {bar:?}, {how}");
                let mut watch = Watch::with_variables(&program);
                let from = watch.take(bar, array);
                let area = watch.values_area().unwrap();
                let to = if index == 4 {
                    (from.0, area.bottom() - 1)
                } else {
                    (from.0 + 3, from.1 + 2)
                };
                watch.drag_to(to, &program);
                watch.now += ms(100);
                watch.look();
                watch.stops(&program);

                end(&mut watch);
                watch.step(next);
                let chosen = watch.chosen();
                let there = |watch: &mut Watch, program: &Program| {
                    for at in [(to.0 + 5, to.1 - 3), to, from, (to.0, area.bottom() - 1)] {
                        watch.drag_to(at, program);
                        watch.now += ms(300);
                        watch.look();
                        watch.wheel(PointerKind::ScrollDown, (at.0, at.1.min(from.1)), program);
                        assert_eq!(watch.chosen(), chosen, "{context}");
                        let lines = watch.variables();
                        let is_dark = |line: &String| !line.contains(['▼', '━', '┃']);
                        assert!(lines.iter().all(is_dark), "{context}: {lines:?}");
                    }
                };
                there(&mut watch, next);
                // It is there again, and still nobody holds it.
                watch.step(&program);
                there(&mut watch, &program);
                match how {
                    "up" => watch.let_go(to, &program),
                    "no button" => _ = watch.mouse(PointerKind::Move, to),
                    _ => {}
                }
                assert_eq!(watch.chosen(), chosen, "{context}");
                // From now on the mouse is as ever.
                let down = if bar == Bar::Edge { -2 } else { 2 };
                watch.pull(bar, array, (3, down), &program);
                assert_ne!(watch.chosen(), chosen, "{context}");
            }
        }
    }
}

/// A computer that has much to do does not take it out of the hand.
#[test]
fn what_did_not_fit_is_still_held() {
    let program = in_solve("solve", cells(300, 90), "");
    let late = |whole: Whole| Whole::Narrow(0, Box::new(whole));
    let busy = with_rows(6, 3).called(
        "solve",
        [("h", late(line(200))), ("g", late(cells(300, 90)))],
    );
    for (bar, array) in HELD {
        let mut watch = Watch::with_variables(&program);
        let from = watch.take(bar, array);
        let to = (from.0 + 4, from.1 + 3);
        watch.drag_to(to, &program);
        let before = watch.chosen();
        watch.goes_on();
        watch.answers(&busy);
        watch.draw();
        assert!(
            watch
                .variables()
                .iter()
                .any(|line| line.ends_with("(limit exceeded)"))
        );
        for at in [(to.0 + 2, to.1 + 2), from] {
            watch.mouse(PointerKind::Drag(LEFT), at);
            watch.draw();
            assert_eq!(watch.chosen(), before, "{bar:?}");
        }
        // It runs for long, and then it stands with values as before.
        watch.goes_on();
        watch.now += ms(3000);
        watch.look();
        watch.draw();
        watch.stops(&program);
        watch.drag_to((from.0 + 6, from.1 + 5), &program);
        assert_ne!(watch.chosen(), before, "{bar:?}");
        assert_one_moment(&mut watch);
    }
}

// ---------------------------------------------------------------------------------------------
// The wheel.

/// It goes on with what it began with, whatever comes below the mouse.
#[test]
fn the_wheel_keeps_what_it_turns() {
    let program = with_rows(300, 300);
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let down = PointerKind::ScrollDown;
    // On the empty line below the rows of `b`, in the column of the rail. The rail of `c` comes there.
    let (_, edge) = watch.thumb(Bar::Edge, "b");
    let at = (area.right() - 2, edge);
    let mut rails = 0;
    watch.expand("c", &program);
    watch.now += GAP;
    let first = watch.rows("b");
    for _ in 0..40 {
        let before = watch.app.debug_values().last_drawn().unwrap().scroll();
        // Also after it stood still: only the mouse makes another one the target.
        watch.now += ms(600);
        watch.wheel(down, at, &program);
        let drawn = watch.app.debug_values().last_drawn().unwrap();
        assert_eq!(drawn.scroll(), before + 3);
        if let Some(b) = drawn.entry(&variable("main", "b")) {
            assert!(b.rows.shown.is_empty() || b.rows.shown.end == first.end);
        }
        rails += usize::from(watch.entry("c").rail.contains(&usize::from(at.1 - area.y)));
        // Nothing lights up while the page moves below it.
        assert!(!watch.variables().iter().any(|line| line.starts_with('▼')));
    }
    assert!(rails > 30);
    watch.mouse(PointerKind::Move, (at.0, at.1 + 1));
    assert!(watch.variables()[0].starts_with('▼'));
}

/// To the side: with a key, on the bar beside the name, and from a wheel that turns to the side.
#[test]
fn the_wheel_moves_an_array_to_the_side() {
    let program = with_rows(300, 300);
    let mut watch = Watch::with_variables(&program);
    let start = watch.chosen();
    let turn = |watch: &mut Watch, kind, is_alt: bool, at: (u16, u16)| {
        watch.now += GAP;
        watch.mouse_leaves();
        let mut event = pointer(kind, at.0, at.1);
        event.modifiers.alt = is_alt;
        assert!(watch.events([TerminalEvent::Pointer(event)]), "{kind:?}");
        watch.stops(&program);
        let columns = ["a", "b", "c"].map(|name| watch.columns(name).start);
        let rows = ["b", "c"].map(|name| watch.rows(name).start);
        assert_eq!(rows, [0, 0]);
        columns
    };
    use PointerKind::{ScrollDown, ScrollLeft, ScrollRight, ScrollUp};
    let bar = watch.thumb(Bar::Columns, "b");
    let (a, b) = (watch.thumb(Bar::Values, "a"), within(&watch, "b"));
    assert_eq!(turn(&mut watch, ScrollDown, false, bar), [0, 3, 0]);
    assert_eq!(turn(&mut watch, ScrollDown, true, b), [0, 6, 0]);
    assert_eq!(turn(&mut watch, ScrollRight, false, b), [0, 9, 0]);
    assert_eq!(turn(&mut watch, ScrollRight, false, a), [3, 9, 0]);
    assert_eq!(turn(&mut watch, ScrollLeft, false, b), [3, 6, 0]);
    assert_eq!(turn(&mut watch, ScrollUp, true, b), [3, 3, 0]);
    assert_eq!(turn(&mut watch, ScrollUp, false, bar), [3, 0, 0]);
    assert_eq!(turn(&mut watch, ScrollUp, true, a), [0, 0, 0]);
    let end = watch.chosen();
    assert_eq!(end, start, "nothing else was changed");
    // Where nothing can be moved to the side nothing moves, and above all not the page.
    let area = watch.values_area().unwrap();
    for at in [(area.x + 3, area.y + 1), (area.x + 3, area.bottom() - 1)] {
        watch.now += GAP;
        watch.mouse(ScrollRight, at);
        assert_eq!(watch.chosen(), start);
    }

    // While the page moves, a finger that is not quite straight moves no array.
    watch.now += GAP;
    let b = within(&watch, "b");
    for kind in [ScrollDown, ScrollRight, ScrollDown, ScrollRight] {
        watch.now += ms(20);
        watch.mouse(kind, b);
    }
    watch.stops(&program);
    assert_eq!(watch.columns("b").start, 0);
    // Turned too far it is at the end, and the first turn back is one from there.
    watch.now += GAP;
    let bar = watch.thumb(Bar::Columns, "c");
    for _ in 0..80 {
        watch.now += ms(20);
        watch.mouse(ScrollDown, bar);
    }
    watch.stops(&program);
    let last = watch.columns("c");
    assert_eq!(last.end, 100);
    watch.wheel(ScrollUp, bar, &program);
    assert_eq!(watch.columns("c").start, last.start - 3);
}

/// What it turned is gone or folded: the page moves, and not what is in that place now.
#[test]
fn a_wheel_without_its_array_turns_the_page() {
    let program = in_solve("solve", cells(300, 90), "");
    let next = in_solve("other", cells(300, 90), "");
    let mut watch = Watch::with_variables(&program);
    // The page is a little higher than the screen.
    watch.size.1 = 30;
    watch.stops(&program);
    let at = watch.thumb(Bar::Rows, "g");
    watch.wheel(PointerKind::ScrollDown, at, &program);
    assert_eq!(watch.rows("g").start, 3);
    let scroll = |watch: &Watch| watch.app.debug_values().last_drawn().unwrap().scroll();
    assert_eq!(scroll(&watch), 0);
    watch.step(&next);
    for _ in 0..3 {
        watch.now += ms(50);
        watch.wheel(PointerKind::ScrollDown, at, &next);
    }
    assert_eq!(watch.rows("g").start, 0);
    assert!(scroll(&watch) > 0);
}

// ---------------------------------------------------------------------------------------------
// What ends a drag, and what stays.

/// However it ends, the array is where it was moved to, and the mouse moves nothing any more.
#[test]
fn a_drag_of_a_bar_ends_like_that_of_the_line() {
    type End = fn(&mut Watch);
    let ends: [(&str, End); 11] = [
        ("a new press", |watch| _ = watch.click(3, 3)),
        ("the tab", |watch| {
            let place = watch.place(DetailTab::Debug);
            watch.click(place.x, place.y);
        }),
        ("the line", |watch| {
            let area = watch.values_area().unwrap();
            watch.click(area.x - 1, area.y + 3);
            watch.pointer(PointerKind::Up(LEFT), area.x - 1, area.y + 3);
        }),
        ("the details", |watch| {
            let area = watch.info.detail_area;
            watch.click(area.x + 3, area.y + 20);
        }),
        ("another button", |watch| {
            let area = watch.values_area().unwrap();
            watch.pointer(
                PointerKind::Down(MouseButton::Right),
                area.x + 9,
                area.y + 9,
            );
        }),
        ("no button", |watch| {
            _ = watch.pointer(PointerKind::Move, 90, 20)
        }),
        ("a dialog", |watch| {
            watch.press(char(':'));
            watch.pointer(PointerKind::Drag(LEFT), 90, 20);
            watch.press(KeyCode::Escape);
        }),
        ("V", |watch| {
            watch.press(char('V'));
            watch.draw();
            watch.press(char('V'));
        }),
        ("the Test tab", |watch| {
            watch.press(KeyCode::Tab);
            watch.draw();
            watch.press(KeyCode::Tab);
        }),
        ("another sample", |watch| {
            watch.press(char('j'));
            watch.draw();
            watch.press(char('k'));
        }),
        ("another size", |watch| {
            watch.size.1 += 3;
            watch.draw();
            watch.size.1 -= 3;
        }),
    ];
    let program = with_rows(300, 300);
    for (name, end) in ends {
        for (bar, array) in BARS {
            let mut watch = Watch::with_variables(&program);
            if bar == Bar::Page {
                watch.expand("b", &program);
            }
            let from = watch.take(bar, array);
            let to = (from.0 + 5, from.1 + 4);
            watch.drag_to(to, &program);
            let chosen = watch.chosen();
            end(&mut watch);
            watch.stops(&program);
            let context = format!("{bar:?}, {name}");
            assert_eq!(watch.chosen(), chosen, "{context}");
            for at in [(to.0 + 9, to.1 + 9), from] {
                watch.drag_to(at, &program);
            }
            watch.now += ms(500);
            watch.stops(&program);
            assert_eq!(watch.chosen(), chosen, "{context}");
            watch.let_go(from, &program);
            assert_eq!(watch.chosen(), chosen, "{context}");
            assert_eq!(watch.app.detail_scroll(), 0, "{context}");
        }
    }
}

/// Another height and width of the terminal and back, also where the name of the array has to be over
/// its rows only at some of them: the rows, the columns, and the heights are as before.
#[test]
fn the_places_stay_over_every_size_of_the_terminal() {
    let program = with_rows(34, 300);
    for name in ["b", "c"] {
        for is_moved in [false, true] {
            let mut watch = Watch::with_variables(&program);
            watch.expand("b", &program);
            watch.press_at(']', &program);
            watch.press_at(']', &program);
            if name == "c" {
                watch.press_at(']', &program);
                watch.expand("c", &program);
            }
            watch.now += GAP;
            watch.undrawn([char('L'); 9]);
            watch.stops(&program);
            let area = watch.values_area().unwrap();
            let at = (area.x + 9, area.y + 15);
            for _ in 0..if name == "b" { 4 } else { 40 } {
                watch.wheel(PointerKind::ScrollDown, at, &program);
            }
            if is_moved {
                // The columns stay where they were kept, too.
                watch.now += ms(1000);
            }
            watch.mouse_leaves();
            watch.stops(&program);
            watch.now += ms(1000);
            watch.look();
            let (before, size) = (watch.variables(), watch.size);
            let rows = watch.rows(name);
            for (width, height) in [
                (102, 41),
                (102, 50),
                (102, 20),
                (102, 43),
                (70, 40),
                (81, 30),
                (82, 30),
                (160, 60),
                (102, 12),
            ] {
                watch.size = (width, height);
                watch.stops(&program);
                watch.draw();
                if width > 81 && height > 12 {
                    let now = watch.rows(name);
                    assert_eq!(now.start, rows.start, "{name} in {width} x {height}");
                }
                watch.size = size;
                watch.stops(&program);
                assert_eq!(watch.variables(), before, "{name} in {width} x {height}");
            }
        }
    }
}

/// Where there is no room for the details beside them.
#[test]
fn the_bars_are_there_in_a_narrow_view_too() {
    let program = with_rows(300, 300);
    let mut watch = Watch::with_variables(&program);
    watch.size = (78, 30);
    watch.draw();
    watch.press(char('V'));
    watch.stops(&program);
    watch.pull(Bar::Edge, "b", (0, 4), &program);
    assert_eq!(watch.rows("b"), 0..9);
    watch.pull(Bar::Rows, "b", (0, 50), &program);
    assert_eq!(watch.rows("b"), 291..300);
    watch.pull(Bar::Columns, "b", (70, 0), &program);
    assert_eq!(watch.columns("b").end, 100);
    watch.pull(Bar::Values, "a", (70, 0), &program);
    assert_eq!(watch.columns("a").end, 200);
    watch.pull(Bar::Page, "", (0, 30), &program);
    let drawn = watch.app.debug_values().last_drawn().unwrap();
    assert!(drawn.max_scroll() > 0 && drawn.scroll() == drawn.max_scroll());
}

/// VS Code tells of the mouse in pixels: small steps within a cell move an array as well.
#[test]
fn pixels_move_a_bar_more_finely_than_cells() {
    let program = with_rows(900, 300);
    let mut watch = Watch::with_variables(&program);
    let from = watch.thumb(Bar::Columns, "b");
    let metrics = TerminalPixelMetrics::validated(102, 40, 1_020, 800, 10, 20).unwrap();
    watch.mouse = MouseMode::Pixels {
        metrics,
        origin: mouse::PixelCoordinateOrigin::ZeroBased,
        generation: 7,
    };
    let event = |kind, dx: u32| {
        let (x, y) = (u32::from(from.0) * 10 + dx, u32::from(from.1) * 20 + 9);
        TerminalEvent::Pointer(pixel_pointer(kind, x, y, Some(7)))
    };
    watch.events([event(PointerKind::Down(LEFT), 5)]);
    let mut places = std::collections::BTreeSet::new();
    let mut last = 0;
    for dx in 5..55 {
        watch.events([event(PointerKind::Drag(LEFT), dx)]);
        watch.stops(&program);
        let now = watch.columns("b").start;
        // A hand that trembles moves nothing, and nothing jumps when it moves.
        assert!(now >= last && now <= last + 1, "{now} after {last}");
        assert!(dx >= 10 || now == 0);
        places.insert(now);
        last = now;
    }
    assert!(places.len() > 9, "{places:?} for 5 cells");
    watch.events([event(PointerKind::Up(LEFT), 54)]);
    watch.stops(&program);
    assert_eq!(watch.columns("b").start, last);
}

/// Until atc ends, for each source and each function.
#[test]
fn heights_stay_and_belong_to_one_source() {
    let program = with_rows(300, 300);
    let mut watch = Watch::with_variables(&program);
    watch.pull(Bar::Edge, "b", (0, 6), &program);
    watch.expand("c", &program);
    watch.pull(Bar::Columns, "b", (3, 0), &program);
    let as_before = |watch: &mut Watch, name: &str| {
        watch.mouse_leaves();
        watch.now += GAP;
        watch.stops(&program);
        (watch.variables(), watch.entry(name).height)
    };
    let before = as_before(&mut watch, "b");
    assert_eq!(before.1, 11);

    // Debugged anew, after a Refresh, and after another contest.
    watch.press(char('D'));
    watch.ended();
    watch.runs();
    assert_eq!(as_before(&mut watch, "b"), before);
    let generation = watch.generation.clone();
    watch.change_view(Some(OTHER_CONTEST));
    watch.draw();
    watch.generation = generation;
    watch.change_view(None);
    watch.select(D, "D.cpp", 2);
    assert_eq!(as_before(&mut watch, "b"), before);

    // Another source has heights of its own, and another function, too.
    watch.press(KeyCode::Escape);
    watch.ended();
    watch.write("D.2.cpp", BUILT);
    watch.select(D, "D.2.cpp", 2);
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    assert_eq!(as_before(&mut watch, "b").1, 5);
    watch.press(KeyCode::Escape);
    watch.ended();
    watch.select(D, "D.cpp", 2);
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    assert_eq!(as_before(&mut watch, "b"), before);
}

/// Nothing is drawn beside its place, wherever the mouse is and whatever it holds.
#[test]
fn no_screen_is_too_small_for_the_bars() {
    let program = Program::main([
        ("n", number(0)),
        ("a", line(200)),
        ("b", cells(300, 100)),
        ("s", Whole::Board(vec!["#.".repeat(50); 40])),
    ]);
    let mut watch = Watch::with_variables(&program);
    watch.size = (78, 30);
    watch.draw();
    watch.press(char('V'));
    let mut random = Random(5);
    for width in (4..70).step_by(5) {
        for height in [6, 9, 14, 23] {
            watch.size = (width, height);
            watch.stops(&program);
            for _ in 0..12 {
                let mut at = || {
                    let x = random.below(u64::from(width) + 1) as u16;
                    (x, random.below(u64::from(height) + 1) as u16)
                };
                let (from, to) = (at(), at());
                for (kind, at) in [
                    (PointerKind::Move, from),
                    (PointerKind::Down(LEFT), from),
                    (PointerKind::Drag(LEFT), to),
                    (PointerKind::Up(LEFT), to),
                    (PointerKind::ScrollDown, to),
                ] {
                    watch.now += ms(100);
                    watch.mouse(kind, at);
                    watch.draw();
                    watch.stops(&program);
                }
            }
        }
    }
}
