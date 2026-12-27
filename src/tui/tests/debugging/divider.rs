//! The line between the details and the variables, moved with the mouse: what is drawn and what is
//! asked for meanwhile, and what is left of it afterwards. What the mouse alone does with it is
//! tested with `debug_values::divider`.

use super::*;
use crate::debugger::Stream;
use crate::tui::debug_values::program::{Program, Whole, key, number, row, table};
use ratatui::style::Color;

const LEFT: MouseButton = MouseButton::Left;
/// 140 columns for both sides and the line.
const SIZE: (u16, u16) = (142, 40);

/// An array of `length` elements before a table, and what `n` is.
fn with_length(n: u32, length: u32) -> Program {
    let rows = |row: u32| {
        (0..100)
            .map(|column| row * 100 + column)
            .collect::<Vec<_>>()
    };
    Program::main([
        ("n", number(n)),
        ("a", row(0..length)),
        ("dp", table((0..100).map(rows))),
    ])
}

fn program() -> Program {
    with_length(200, 200)
}

impl Watch {
    fn divided(program: &Program) -> Self {
        let mut watch = Self::with_variables(program);
        watch.size = SIZE;
        watch.stops(program);
        watch
    }

    /// The same with the last elements of `a` in view.
    fn at_the_end(program: &Program) -> Self {
        let mut watch = Self::divided(program);
        watch.now += GAP;
        watch.undrawn([char('L'); 100]);
        watch.stops(program);
        assert!(watch.range().ends_with("–199 / 200"), "{}", watch.range());
        watch
    }

    /// Where the line was drawn last.
    #[track_caller]
    fn divider(&self) -> u16 {
        self.values_area().expect("the variables are drawn").x - 1
    }

    /// The columns between which the line can be.
    fn ends(&self) -> (u16, u16) {
        let both = self.info.detail_area;
        (both.x + 30, both.right() - 31)
    }

    /// Somewhere on the line.
    fn y(&self) -> u16 {
        self.info.detail_area.y + 12
    }

    #[track_caller]
    fn hold(&mut self) {
        let (x, y) = (self.divider(), self.y());
        assert!(self.pointer(PointerKind::Down(LEFT), x, y));
    }

    fn drag(&mut self, x: u16) -> bool {
        let y = self.y();
        self.pointer(PointerKind::Drag(LEFT), x, y)
    }

    fn release(&mut self, x: u16) -> bool {
        let y = self.y();
        self.pointer(PointerKind::Up(LEFT), x, y)
    }

    /// From where it is to `x`, and what is asked for then is told.
    fn move_to(&mut self, x: u16, program: &Program) {
        self.hold();
        self.drag(x);
        self.draw();
        self.release(x);
        self.stops(program);
        assert_eq!(self.divider(), x);
    }

    /// How often anything was asked for.
    pub(super) fn asked(&self) -> usize {
        self.last().views.borrow().len()
    }

    /// What part of `a` is visible.
    fn range(&mut self) -> String {
        self.draw();
        let drawn = self.app.debug_values().last_drawn().unwrap();
        let entry = drawn.entry(&key("main", "a")).unwrap();
        entry.columns.range(false)
    }

    /// The visible elements of `a`, whose values are their indices.
    fn elements(&mut self) -> Vec<u32> {
        let variables = self.variables();
        let line = variables.iter().find(|line| line.starts_with("  a = "));
        let line = line.unwrap_or_else(|| panic!("{variables:?}"));
        let values = line.split(['{', '}']).nth(1).unwrap();
        let drawn: Vec<u32> = values
            .split(", ")
            .filter_map(|it| it.parse().ok())
            .collect();
        // What it tells of itself is what is drawn. The range can be over the last ones.
        let [_, columns] = self.part("main", "a");
        let columns: Vec<_> = columns.map(|column| column as u32).collect();
        if line.contains(" / ") {
            assert!(columns.starts_with(&drawn), "{line}: {columns:?}");
        } else {
            assert_eq!(columns, drawn, "{line}");
        }
        columns
    }

    /// `a` is shown from the element `wanted` on, or up to its end if there is room for more.
    #[track_caller]
    fn assert_place(&mut self, wanted: u32, context: &str) {
        let elements = self.elements();
        let (first, last) = (elements[0], *elements.last().unwrap());
        let is_right = first == wanted || first < wanted && last == 199;
        assert!(is_right, "{context}: {elements:?} instead of {wanted}");
    }

    /// One turn of the loop with a drawing, and what follows it.
    fn frame(&mut self) {
        self.draw();
        super::super::super::apply_detail_scroll_reconciliation(&mut self.app, &mut self.layout);
        if let Some(max) = self.info.max_detail_scroll {
            self.app.clamp_detail_scroll(max);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What is asked for.

/// The widest area is asked for once, and the last one at the end.
#[test]
fn a_drag_asks_twice_however_far_it_goes() {
    let program = program();
    for keys in [
        "",
        "LLLLLLLLLLLLLLLLLLLLLLLLLLLLLLLLLL",
        "]]LLLLLLLLLLLLLLLLLLLLLLJJJJ",
        "]]LLJ",
    ] {
        let mut watch = Watch::divided(&program);
        for key in keys.chars() {
            watch.press_at(key, &program);
        }
        let (before, view, asked) = (watch.variables(), watch.view(), watch.asked());
        let (from, (first, last)) = (watch.divider(), watch.ends());
        watch.hold();
        watch.draw();
        assert_eq!(watch.asked(), asked, "a press asks for nothing");
        let there = (first..=last)
            .chain((first..=last).rev())
            .chain(first..=from);
        for x in there {
            watch.drag(x);
            // What was there before the answer stays, also for the first column.
            let lines = watch.variables();
            assert_eq!(watch.divider(), x);
            assert_eq!(lines[1], "  n = 200");
            watch.stops(&program);
            assert_eq!(watch.asked(), asked + 1, "{x}");
        }
        watch.release(from);
        watch.draw();
        watch.stops(&program);
        assert_eq!(watch.asked(), asked + 2);
        assert_eq!(watch.view(), view, "{keys}");
        assert_eq!(watch.variables(), before, "{keys}");
    }
}

/// What is visible is always the place that the user chose, from the first drawing on, also before
/// an answer is there and with one that comes late.
#[test]
fn a_drag_never_shows_another_part_of_an_array() {
    let program = program();
    let mut watch = Watch::at_the_end(&program);
    let from = watch.divider();
    let (first, last) = watch.ends();
    let wanted = watch.elements()[0];
    watch.hold();
    watch.assert_place(wanted, "held");
    for x in [from - 1, first, last, first, from + 20] {
        watch.drag(x);
        watch.assert_place(wanted, "before the answer");
        watch.unanswered();
        watch.assert_place(wanted, "still before it");
        watch.answers(&program);
        watch.assert_place(wanted, "with the answer");
    }
    // Released before the widest part came.
    watch.release(from + 20);
    watch.unanswered();
    watch.assert_place(wanted, "released");
    watch.answers(&program);
    watch.assert_place(wanted, "at the end");
    assert_eq!(watch.divider(), from + 20);
    // It asks for what fits now, and for nothing more.
    let width = watch.values_area().unwrap().width;
    assert_eq!(watch.view().size.width(), width);
}

/// Steps while the line moves: each stop shows its own values, and what is on the way when the
/// button is released comes for the last width.
#[test]
fn steps_go_on_while_the_line_moves() {
    let at = |n: u32| with_length(n, 200);
    let mut watch = Watch::at_the_end(&at(0));
    let from = watch.divider();
    let asked = watch.asked();
    let wanted = watch.elements()[0];
    watch.hold();
    for n in 1..60 {
        let x = from - 20 + n as u16 % 40;
        watch.drag(x);
        watch.goes_on();
        watch.now += Duration::from_millis(5);
        let shown = watch.variables()[1].clone();
        assert_eq!(shown, format!("  n = {}", n - 1));
        watch.drag(x + 1);
        watch.stops_without_values();
        watch.now += Duration::from_millis(5);
        assert_eq!(watch.variables()[1], shown);
        assert_eq!(watch.divider(), x + 1);
        watch.answers(&at(n));
        assert_eq!(watch.variables()[1], format!("  n = {n}"));
        watch.assert_place(wanted, "at a stop");
        assert_eq!(watch.asked(), asked + 1, "the steps ask for nothing");
    }
    // Values that never come do not stay either.
    watch.goes_on();
    for x in from..from + 30 {
        watch.drag(x);
        watch.now += Duration::from_millis(10);
        watch.draw();
    }
    assert_eq!(watch.variables(), ["Running..."]);
    // Released while it runs.
    watch.release(from + 7);
    assert_eq!(watch.variables(), ["Running..."]);
    watch.stops_without_values();
    watch.answers(&at(99));
    assert_eq!(watch.variables()[1], "  n = 99");
    watch.assert_place(wanted, "after all of them");
    assert_eq!(watch.divider(), from + 7);
    assert_eq!(watch.asked(), asked + 2);
}

/// An array that is shorter for a while, as after `resize`, `clear`, and `push_back`.
#[test]
fn an_array_that_changes_its_length_meanwhile_is_shown_where_it_would_be() {
    // Where it is without a drag.
    let expected = {
        let mut watch = Watch::at_the_end(&program());
        watch.goes_on();
        watch.stops(&with_length(200, 10));
        watch.goes_on();
        watch.stops(&program());
        watch.variables()
    };
    assert!(expected[3].ends_with("–199 / 200"), "{expected:?}");
    let growing: Vec<u32> = (130..192).collect();
    for lengths in [
        &[10][..],
        &[0],
        &[199],
        &[185],
        &[150, 120, 60, 10, 0, 3],
        &[201, 230, 10],
        &[0, 1, 2, 3],
        &growing,
    ] {
        // Released while it stands with the last of these lengths, while it runs after that, once it
        // is as long as before, and without a release that anybody tells of.
        for released in 0..4 {
            let context = format!("{lengths:?}, {released}");
            let mut watch = Watch::at_the_end(&program());
            let from = watch.divider();
            let asked = watch.asked();
            let wanted = watch.elements()[0];
            watch.hold();
            watch.drag(from - 30);
            watch.stops(&program());
            for &length in lengths {
                watch.goes_on();
                watch.now += Duration::from_millis(5);
                watch.drag(from - 20);
                watch.stops_without_values();
                let program = with_length(200, length);
                // Its last elements, or from where it was if it is long enough. That is so with the
                // first answer already, and at any place of the line.
                let check = |watch: &mut Watch| {
                    let elements = watch.elements();
                    assert_eq!(elements.is_empty(), length == 0, "{context}");
                    if let Some(last) = elements.last()
                        && elements[0] != wanted
                    {
                        assert_eq!(last + 1, length, "{context}: {elements:?}");
                    }
                };
                watch.answers(&program);
                if length <= wanted {
                    check(&mut watch);
                }
                watch.stops(&program);
                check(&mut watch);
                watch.drag(from + 5);
                check(&mut watch);
                // It is asked for once more at most, and not again and again.
                let asked = watch.asked();
                for _ in 0..5 {
                    watch.answers(&program);
                    watch.draw();
                }
                assert_eq!(watch.asked(), asked, "{context}");
            }
            let short = with_length(200, *lengths.last().unwrap());
            let release = |watch: &mut Watch| {
                watch.drag(from);
                if released == 3 {
                    let y = watch.y();
                    watch.pointer(PointerKind::Move, from + 9, y);
                } else {
                    watch.release(from);
                }
                watch.draw();
            };
            if released == 0 || released == 3 {
                release(&mut watch);
                watch.stops(&short);
            }
            watch.goes_on();
            watch.now += Duration::from_millis(500);
            assert_eq!(watch.variables(), ["Running..."], "{context}");
            if released == 1 {
                release(&mut watch);
            }
            watch.stops_without_values();
            watch.answers(&program());
            if *lengths.last().unwrap() <= wanted {
                // The first answer already. What it was asked for with a length that reaches the
                // place is for that length, as after every `push_back`.
                watch.assert_place(wanted, &context);
            }
            if released == 2 {
                release(&mut watch);
            }
            watch.stops(&program());
            assert_eq!(watch.variables(), expected, "{context}");
            // Twice for the drag, and never for an array that changes its length.
            let count = watch.asked() - asked;
            assert!(count <= 2, "{context}: {count}");
        }
    }
}

/// What is too much for the widest area is there again for the last one.
#[test]
fn what_did_not_fit_while_it_moved_comes_back() {
    let narrow = |columns| Whole::Narrow(columns, Box::new(row(0..5)));
    let columns = {
        let watch = Watch::divided(&Program::main([("a", row(0..5))]));
        watch.view().size.columns()
    };
    let program = Program::main([("a", row(0..5)), ("b", narrow(columns))]);
    let last = "  b = {0, 1, 2, 3, 4}";
    for is_told in [true, false] {
        let mut watch = Watch::divided(&program);
        assert_eq!(watch.variables()[2], last);
        let from = watch.divider();
        watch.hold();
        watch.drag(from + 3);
        watch.stops(&program);
        assert_eq!(watch.variables()[2], "  b (limit exceeded)");
        // Released outside of the terminal, the mouse only comes back.
        if is_told {
            watch.release(from + 3);
        } else {
            let y = watch.y();
            watch.pointer(PointerKind::Move, from + 40, y);
        }
        watch.stops(&program);
        assert_eq!(watch.variables()[2], last);
        assert_eq!(watch.divider(), from + 3);
    }
}

// ---------------------------------------------------------------------------------------------
// What the mouse does and does not do.

#[test]
fn one_click_on_the_line_changes_nothing() {
    let program = program();
    let mut watch = Watch::at_the_end(&program);
    watch.last().write(Stream::Stdout, "7\n".repeat(100));
    watch.now += GAP;
    watch.stops(&program);
    watch.press_at(']', &program);
    assert_eq!(watch.mark(), "dp");
    let (values, area) = (watch.values_area().unwrap(), watch.info.detail_area);
    watch.pointer(PointerKind::ScrollDown, area.x + 3, watch.y());
    watch.move_to(watch.divider() + 13, &program);
    let state = |watch: &mut Watch| {
        let screen = watch.draw();
        let scroll = watch.app.detail_scroll();
        let revision = watch.app.detail_revision();
        (
            screen,
            scroll,
            revision,
            watch.mark(),
            watch.view(),
            watch.asked(),
        )
    };
    let before = state(&mut watch);
    assert!(before.1 > 0);
    assert_eq!(before.3, "dp");
    let changes = watch.app.debug_values().changes();
    // At the top, where the rows above the details are, and beside an array.
    for y in [
        area.y,
        area.y + 1,
        values.y + 3,
        values.y + 8,
        area.bottom() - 1,
    ] {
        let x = watch.divider();
        watch.now += GAP;
        assert!(watch.pointer(PointerKind::Down(LEFT), x, y));
        assert_eq!(
            watch.draw()[usize::from(y)].chars().nth(x.into()),
            Some('┃')
        );
        assert!(watch.pointer(PointerKind::Up(LEFT), x, y));
        assert_eq!(state(&mut watch), before, "{y}");
        assert_eq!(watch.app.debug_values().changes(), changes);
    }
}

#[test]
fn a_double_click_brings_the_middle_back() {
    let program = program();
    let mut watch = Watch::divided(&program);
    let middle = watch.divider();
    let click = |watch: &Watch, x: u16, y: u16| {
        [PointerKind::Down(LEFT), PointerKind::Up(LEFT)].map(|kind| watch.at(x, y, kind))
    };
    let x = middle + 25;
    watch.move_to(x, &program);
    // All of it at once, as a quick hand on a slow machine.
    watch.now += GAP;
    let y = watch.y();
    let clicks = [click(&watch, x, y), click(&watch, x, y)].concat();
    watch.events(clicks);
    watch.stops(&program);
    assert_eq!(watch.divider(), middle);

    // Clicks on the scrollbar and on an array, before, between, and after.
    watch.last().write(Stream::Stdout, "7\n".repeat(100));
    watch.now += GAP;
    watch.move_to(x, &program);
    assert!(watch.info.detail_scrollbar.is_some());
    for other in [x - 1, x + 4] {
        watch.now += GAP;
        let clicks = [
            click(&watch, other, y),
            click(&watch, x, y),
            click(&watch, other, y),
            click(&watch, x, y),
            click(&watch, other, y),
            click(&watch, other, y),
        ];
        watch.events(clicks.concat());
        watch.stops(&program);
        assert_eq!(watch.divider(), x, "{other}");
    }
    // Short drags one after the other.
    for to in [x + 1, x, x + 1, x] {
        watch.now += Duration::from_millis(50);
        watch.hold();
        watch.drag(to);
        watch.release(to);
        watch.draw();
        assert_eq!(watch.divider(), to);
    }
}

/// Neither the details nor the variables move while the line only changes how it looks.
#[test]
fn the_line_is_lit_and_nothing_else_moves() {
    let mut watch = Watch::divided(&program());
    let (x, y) = (watch.divider(), watch.y());
    let looks = |watch: &mut Watch| {
        watch.look();
        let mut terminal = Terminal::new(TestBackend::new(SIZE.0, SIZE.1)).unwrap();
        let draw = |frame: &mut ratatui::Frame<'_>| {
            view::render(frame, &watch.app, &mut watch.layout);
        };
        terminal.draw(draw).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let area = watch.info.detail_area;
        let cells: Vec<_> = (area.y..area.bottom()).map(|y| &buffer[(x, y)]).collect();
        let look = (cells[0].symbol().to_owned(), cells[0].fg);
        // All of it, from the name of the problem to the bottom line.
        for cell in cells {
            assert_eq!((cell.symbol(), cell.fg), (&*look.0, look.1));
        }
        let mut rest = buffer;
        for y in area.y..area.bottom() {
            rest[(x, y)].reset();
        }
        (look, rest)
    };
    let plain = ("│".to_owned(), Color::DarkGray);
    let hovered = ("│".to_owned(), Color::Cyan);
    let held = ("┃".to_owned(), Color::Cyan);
    let (look, rest) = looks(&mut watch);
    assert_eq!(look, plain);
    let asked = watch.asked();
    watch.pointer(PointerKind::Move, x + 9, y);
    // Drawn once for each change, and not for the moves between them.
    for (kind, at, redraws, look) in [
        (PointerKind::Move, (x + 5, y), false, &plain),
        (PointerKind::Move, (x + 6, y), false, &plain),
        (PointerKind::Move, (x, y), true, &hovered),
        (PointerKind::Move, (x, y), false, &hovered),
        (PointerKind::Move, (x, y + 1), false, &hovered),
        (PointerKind::Down(LEFT), (x, y + 1), true, &held),
        (PointerKind::Drag(LEFT), (x, y + 1), false, &held),
        (PointerKind::Drag(LEFT), (x, y + 9), false, &held),
        (PointerKind::Up(LEFT), (x, y + 9), true, &hovered),
        (PointerKind::Move, (x + 1, y + 9), true, &plain),
        (PointerKind::Move, (x + 1, y + 8), false, &plain),
    ] {
        assert_eq!(watch.pointer(kind, at.0, at.1), redraws, "{kind:?} {at:?}");
        assert_eq!(looks(&mut watch), (look.clone(), rest.clone()));
    }
    assert_eq!(watch.asked(), asked);
    // Each column is drawn once.
    watch.hold();
    for (to, redraws) in [
        (x + 1, true),
        (x + 1, false),
        (x + 3, true),
        (x, true),
        (x, false),
    ] {
        assert_eq!(watch.drag(to), redraws, "{to}");
    }
    let (_, last) = watch.ends();
    assert!(watch.drag(last));
    assert!(!watch.drag(last + 20), "it stays at its end");
    watch.release(last);

    // A dialog that is open has the mouse.
    let mut watch = Watch::divided(&program());
    watch.pointer(PointerKind::Move, x, y);
    let palette = CommandPalette::default();
    let mut terminal = Terminal::new(TestBackend::new(SIZE.0, SIZE.1)).unwrap();
    for (command_palette, color) in [(None, Color::Cyan), (Some(&palette), Color::DarkGray)] {
        terminal
            .draw(|frame| {
                let overlays = view::FrontendOverlays {
                    command_palette,
                    ..Default::default()
                };
                let mouse = MouseMode::Cells;
                let (app, layout) = (&watch.app, &mut watch.layout);
                view::render_frontend_with_mouse_mode(frame, app, layout, mouse, false, overlays);
            })
            .unwrap();
        let top = watch.info.detail_area.y;
        assert_eq!(terminal.backend().buffer()[(x, top)].fg, color);
    }
}

/// Whatever the mouse drags does not touch what it passes.
#[test]
fn a_drag_has_nothing_to_do_with_what_it_passes() {
    let program = program();
    let mut watch = Watch::divided(&program);
    watch.press_at(']', &program);
    watch.last().write(Stream::Stdout, "7\n".repeat(200));
    watch.now += GAP;
    watch.stops(&program);
    let (from, (first, last)) = (watch.divider(), watch.ends());
    // The line passes the tabs, the scrollbar, the headers of the details, and the arrays.
    let revision = watch.app.detail_revision();
    let area = watch.info.detail_area;
    watch.pointer(PointerKind::Move, area.x + 3, area.y + 5);
    assert!(watch.drag.hover_position.is_some());
    watch.hold();
    assert_eq!(watch.drag.hover_position, None);
    for y in [area.y, area.y + 1, area.y + 5, area.y + 9] {
        for x in [first, area.x + 3, last, area.right() - 1, from] {
            watch.pointer(PointerKind::Drag(LEFT), x, y);
            watch.stops(&program);
            assert_eq!(watch.drag.hover_position, None);
        }
    }
    watch.pointer(PointerKind::Up(LEFT), from, area.y + 1);
    watch.stops(&program);
    assert_eq!((watch.divider(), watch.mark()), (from, "a".into()));
    assert_eq!(watch.app.detail_scroll(), 0);
    assert_eq!(watch.app.detail_revision(), revision);
    watch.assert_tab(Some(DetailTab::Debug));

    // The scrollbar passes the line. Its last column is right before the line.
    let scrollbar = watch.info.detail_scrollbar.clone().unwrap();
    let (gutter, thumb) = (
        scrollbar.geometry.gutter,
        scrollbar.geometry.thumb_start_row,
    );
    assert_eq!(gutter.x, from - 1);
    let asked = watch.asked();
    watch.pointer(PointerKind::Down(LEFT), gutter.x, thumb);
    let mut scrolls = Vec::new();
    for (x, y) in [(from, thumb + 3), (from + 9, thumb + 6), (from, thumb + 9)] {
        watch.pointer(PointerKind::Drag(LEFT), x, y);
        let screen = watch.draw();
        let line = screen[usize::from(area.y)].chars().nth(from.into());
        assert_eq!((watch.divider(), line), (from, Some('│')));
        scrolls.push(watch.app.detail_scroll());
    }
    assert!(scrolls.is_sorted() && scrolls[0] > 0, "{scrolls:?}");
    watch.pointer(PointerKind::Up(LEFT), from, thumb + 9);
    watch.drag(from + 9);
    watch.draw();
    assert_eq!((watch.divider(), watch.asked()), (from, asked));
}

/// The place of what is clicked or turned is that of the last drawing.
#[test]
fn what_follows_a_drag_is_for_what_is_drawn_then() {
    let program = program();
    let mut watch = Watch::divided(&program);
    let (from, y) = (watch.divider(), watch.info.detail_area.y + 7);
    // On an array only after the line has moved.
    let to = from - 30;
    let events = [
        (PointerKind::Down(LEFT), from),
        (PointerKind::Drag(LEFT), to),
        (PointerKind::Up(LEFT), to),
        (PointerKind::Down(LEFT), to + 5),
        (PointerKind::Up(LEFT), to + 5),
        // And again from where it is now.
        (PointerKind::Down(LEFT), to),
        (PointerKind::Drag(LEFT), to + 4),
        (PointerKind::Up(LEFT), to + 4),
    ]
    .map(|(kind, x)| watch.at(x, y, kind));
    watch.events(events);
    watch.stops(&program);
    assert_eq!((watch.divider(), watch.mark()), (to + 4, "dp".into()));
}

/// Without a release that anybody told of, the next press is a new one, whatever it is on.
#[test]
fn a_press_elsewhere_ends_a_drag_without_moving_the_line() {
    let program = program();
    let text = "7\n".repeat(200);
    for target in [
        "the tab",
        "an array",
        "the scrollbar",
        "the details",
        "nothing",
    ] {
        let mut watch = Watch::divided(&program);
        watch.last().write(Stream::Stdout, text.clone());
        watch.now += GAP;
        watch.stops(&program);
        let to = watch.divider() - 10;
        watch.hold();
        watch.drag(to);
        watch.stops(&program);
        let area = watch.values_area().unwrap();
        let gutter = watch.info.detail_scrollbar.clone().unwrap().geometry;
        let (x, y) = match target {
            "the tab" => {
                let place = watch.place(DetailTab::Test);
                (place.x, place.y)
            }
            "an array" => (area.x + 3, area.y + 7),
            "the scrollbar" => (gutter.gutter.x, gutter.thumb_start_row),
            "the details" => (watch.info.detail_area.x + 3, area.y + 9),
            _ => (area.x + 3, area.bottom() - 1),
        };
        watch.pointer(PointerKind::Down(LEFT), x, y);
        if target == "the tab" {
            watch.assert_tab(Some(DetailTab::Test));
            watch.press(KeyCode::Tab);
        }
        if target == "an array" {
            assert_eq!(watch.mark(), "dp");
        }
        watch.draw();
        watch.pointer(PointerKind::Drag(LEFT), x + 20, y + 2);
        watch.stops(&program);
        assert_eq!(watch.divider(), to, "{target}");
        assert_eq!(watch.app.detail_scroll() > 0, target == "the scrollbar");
        assert_eq!(watch.view().size.width(), area.width, "{target}");
    }
}

/// VS Code tells of the mouse in pixels.
#[test]
fn pixels_move_the_line_like_cells() {
    let program = program();
    let mut watch = Watch::divided(&program);
    let metrics = TerminalPixelMetrics::validated(142, 40, 1_420, 800, 10, 20).unwrap();
    watch.mouse = MouseMode::Pixels {
        metrics,
        origin: mouse::PixelCoordinateOrigin::ZeroBased,
        generation: 7,
    };
    let pixels = |kind, x: u16, dx: u32, generation| {
        let x = u32::from(x) * 10 + dx;
        TerminalEvent::Pointer(pixel_pointer(kind, x, 250, Some(generation)))
    };
    let from = watch.divider();
    assert!(watch.events([pixels(PointerKind::Move, from, 0, 7)]));
    // Within one cell nothing is drawn.
    for dx in 1..10 {
        assert!(!watch.events([pixels(PointerKind::Move, from, dx, 7)]));
    }
    assert!(watch.events([pixels(PointerKind::Down(LEFT), from, 9, 7)]));
    assert!(!watch.events([pixels(PointerKind::Drag(LEFT), from, 0, 7)]));
    for x in [from + 1, from + 2, from + 20] {
        assert!(watch.events([pixels(PointerKind::Drag(LEFT), x, 4, 7)]));
        assert!(!watch.events([pixels(PointerKind::Drag(LEFT), x, 5, 7)]));
        watch.draw();
        assert_eq!(watch.divider(), x);
    }
    // A release with a place that cannot be known any more: the size of a cell has changed.
    assert!(watch.events([pixels(PointerKind::Up(LEFT), from, 0, 6)]));
    watch.events([pixels(PointerKind::Drag(LEFT), from, 0, 7)]);
    watch.stops(&program);
    assert_eq!(watch.divider(), from + 20);
}

// ---------------------------------------------------------------------------------------------
// What ends a drag, and what stays.

type Step = fn(&mut Watch);

/// The debugging goes on, the ratio stays, and the button that is still down moves nothing.
#[test]
fn a_drag_ends_with_the_place_of_the_line() {
    let ends: [(&str, Step, Step); 7] = [
        (
            "V",
            |watch| _ = watch.press(char('V')),
            |watch| _ = watch.press(char('V')),
        ),
        (
            "V twice before a drawing",
            |watch| {
                watch.now += GAP;
                watch.undrawn([char('V'), char('V')]);
            },
            |_| {},
        ),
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
            "the samples beside it",
            |watch| _ = watch.press(char('s')),
            |watch| _ = watch.press(char('s')),
        ),
        (
            "a wider terminal",
            |watch| watch.size.0 += 40,
            |watch| watch.size = SIZE,
        ),
        (
            "a higher terminal",
            |watch| watch.size.1 += 5,
            |watch| watch.size = SIZE,
        ),
    ];
    let program = program();
    for (name, end, back) in ends {
        let mut watch = Watch::at_the_end(&program);
        let to = watch.divider() - 17;
        watch.hold();
        watch.drag(to);
        watch.stops(&program);
        let changes = watch.app.debug_values().changes();
        end(&mut watch);
        watch.draw();
        // The hand has not noticed.
        let y = watch.y();
        for x in [to + 5, to + 40] {
            watch.pointer(PointerKind::Drag(LEFT), x, y);
            watch.draw();
        }
        watch.pointer(PointerKind::Up(LEFT), to + 40, y);
        back(&mut watch);
        watch.assert_state("running abc400/D.cpp#2");
        // The first answer is for the right place and the right size.
        watch.draw();
        watch.answers(&program);
        let range = watch.range();
        assert!(range.ends_with("–199 / 200"), "{name}: {range}");
        assert_eq!(watch.divider(), to, "{name}");
        let area = watch.values_area().unwrap();
        assert_eq!(watch.view().size.width(), area.width, "{name}");
        assert!(watch.app.debug_values().changes() <= changes + 2, "{name}");
        let asked = watch.asked();
        watch.stops(&program);
        assert_eq!(watch.asked(), asked, "{name}");
    }
}

#[test]
fn a_dialog_takes_the_line_out_of_the_hand() {
    let program = program();
    for is_told in [true, false] {
        let mut watch = Watch::divided(&program);
        let to = watch.divider() + 11;
        watch.hold();
        watch.drag(to);
        watch.stops(&program);
        watch.press(char(':'));
        assert!(watch.dialogs.palette.is_active());
        let y = watch.y();
        let kind = if is_told {
            PointerKind::Up(LEFT)
        } else {
            PointerKind::Drag(LEFT)
        };
        assert!(!watch.pointer(kind, to + 9, y));
        watch.press(KeyCode::Escape);
        assert!(!watch.dialogs.palette.is_active());
        watch.stops(&program);
        watch.drag(to + 20);
        watch.stops(&program);
        assert_eq!(watch.divider(), to);
        let area = watch.values_area().unwrap();
        assert_eq!(watch.view().size.width(), area.width);
    }
}

#[test]
fn a_drag_ends_with_the_debugging() {
    let program = program();
    let mut watch = Watch::divided(&program);
    let to = watch.divider() + 11;
    watch.hold();
    watch.drag(to);
    watch.stops(&program);
    watch.last().complete(EndKind::Finished);
    watch.turn();
    watch.draw();
    assert_eq!(watch.values_area(), None);
    watch.drag(to + 20);
    watch.release(to + 20);
    // The next one begins where the line was left.
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    watch.draw();
    assert_eq!(watch.divider(), to);
    watch.drag(to + 20);
    watch.stops(&program);
    assert_eq!(watch.divider(), to);
}

/// Until atc ends the ratio is what the user chose. A narrow screen only changes what is drawn.
#[test]
fn the_ratio_stays_over_every_change_of_the_screen() {
    let program = program();
    for to in [31, 45, 71, 88, 110] {
        let mut watch = Watch::divided(&program);
        watch.move_to(to, &program);
        let before = watch.variables();
        // Narrower and wider, also where there is no room for both.
        let widths = (60..=200).step_by(3).chain([82, 81, 400]);
        for width in widths {
            watch.size.0 = width;
            watch.draw();
            let is_beside = watch.values_area().is_some();
            assert_eq!(is_beside, width - 2 >= 80, "{width}");
            if is_beside {
                let (first, last) = watch.ends();
                let line = watch.divider();
                assert!((first..=last).contains(&line), "{width}: {line}");
                let exact = f64::from(to - 1) * f64::from(width - 2) / 140.0 + 1.0;
                let expected = exact.clamp(first.into(), last.into());
                assert!((f64::from(line) - expected).abs() <= 0.5, "{width}: {line}");
            }
        }
        watch.size = SIZE;
        watch.stops(&program);
        assert_eq!((watch.divider(), watch.variables()), (to, before));

        // Debugged anew, and the view of another contest and back.
        watch.press(char('D'));
        watch.ended();
        watch.runs();
        watch.stops(&program);
        assert_eq!(watch.divider(), to);
        let generation = watch.generation.clone();
        watch.change_view(Some(OTHER_CONTEST));
        watch.draw();
        watch.generation = generation;
        watch.change_view(None);
        watch.select(D, "D.cpp", 2);
        watch.stops(&program);
        assert_eq!(watch.divider(), to);
    }
}

// ---------------------------------------------------------------------------------------------
// The details beside it.

/// The first elements that are visible of a long line of output.
fn first_words(watch: &Watch, screen: &[String]) -> String {
    let area = watch.info.detail_area;
    let line = &screen[usize::from(area.y + 9)];
    let cells = line.chars().skip(area.x.into()).take(20);
    cells.collect()
}

/// Every width begins with the start of a row. However often the line moves, the text does not creep.
#[test]
fn the_details_are_where_they_were_after_many_drags() {
    let program = program();
    let mut watch = Watch::divided(&program);
    let words = (0..12_000).map(|n| format!("{n} "));
    watch
        .last()
        .write(Stream::Stdout, words.collect::<String>());
    watch.now += GAP;
    watch.stops(&program);
    let area = watch.info.detail_area;
    for _ in 0..30 {
        watch.pointer(PointerKind::ScrollDown, area.x + 3, area.y + 9);
        watch.frame();
    }
    let place = |watch: &mut Watch| {
        watch.frame();
        let screen = watch.draw();
        (watch.app.detail_scroll(), first_words(watch, &screen))
    };
    let before = place(&mut watch);
    assert!(before.0 > 50, "{before:?}");
    let from = watch.divider();
    let (first, last) = watch.ends();
    // One far drag.
    watch.hold();
    for x in (first..=last)
        .chain((first..=last).rev())
        .chain(first..=from)
    {
        watch.drag(x);
        watch.frame();
    }
    watch.release(from);
    assert_eq!(place(&mut watch), before);
    // Many short ones.
    for _ in 0..20 {
        for x in [from + 1, from] {
            watch.now += Duration::from_millis(50);
            watch.hold();
            watch.drag(x);
            watch.frame();
            watch.release(x);
            watch.frame();
        }
    }
    assert_eq!(place(&mut watch), before);
    // The size of the terminal, as in any Watch.
    for width in [130, 111, 97, 170, 142] {
        watch.size.0 = width;
        watch.frame();
    }
    assert_eq!(place(&mut watch), before);

    // After the wheel it is the place of the wheel that stays.
    watch.hold();
    watch.drag(from - 23);
    watch.frame();
    let y = watch.y();
    watch.pointer(PointerKind::ScrollUp, area.x + 3, y);
    let scrolled = place(&mut watch);
    watch.drag(from + 9);
    watch.frame();
    watch.drag(from - 23);
    assert_eq!(place(&mut watch), scrolled);
}
