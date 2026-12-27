//! Several things at once: the mouse on a screen that is not yet what the user wants, a step while
//! something is held or while the wheel stands still, and a window that opens meanwhile.

use super::*;

/// The page is moved far, and its values are not there yet. So the screen shows another place.
fn scrolled_far(program: &Program, notches: usize) -> Watch {
    let mut watch = Watch::with_variables(program);
    watch.expand("c", program);
    watch.now += GAP;
    watch.mouse_leaves();
    watch.stops(program);
    let area = watch.values_area().unwrap();
    for _ in 0..notches {
        watch.mouse(PointerKind::ScrollDown, (area.x + 9, area.y + 1));
    }
    watch.unanswered();
    watch.now += ms(5);
    watch.look();
    watch.draw();
    watch
}

fn edge_of(watch: &Watch, name: &str) -> (u16, u16) {
    let area = watch.values_area().unwrap();
    (
        area.x + 9,
        area.y + watch.entry(name).edge.expect("it is on the screen") as u16,
    )
}

fn scroll(watch: &Watch) -> usize {
    watch.app.debug_values().last_drawn().unwrap().scroll()
}

// ---------------------------------------------------------------------------------------------
// The lower edge.

/// On a screen that is not where the user wants it to be, the lower edge is somewhere else than it
/// seems. It cannot be taken before the screen is there, and that click does nothing at all.
#[test]
fn an_edge_can_be_taken_only_where_it_is() {
    let program = with_rows(300, 300);
    for notches in [30, 90] {
        let mut watch = scrolled_far(&program, notches);
        assert_eq!(scroll(&watch), 0, "the values are on their way");
        let (x, y) = edge_of(&watch, "b");
        let chosen = watch.chosen();
        for _ in 0..2 {
            assert!(watch.mouse(PointerKind::Down(LEFT), (x, y)));
            for to in [y + 1, y + 9, y - 2] {
                watch.mouse(PointerKind::Drag(LEFT), (x, to));
                assert_eq!(watch.chosen(), chosen, "{notches}");
            }
            watch.mouse(PointerKind::Up(LEFT), (x, y - 2));
        }
        assert_eq!(watch.chosen(), chosen, "{notches}");
        // Then everything is as it was scrolled to, and an edge there goes by one row for one line.
        watch.stops(&program);
        assert_eq!(scroll(&watch), 3 * notches);
        watch.now += GAP;
        for _ in 0..notches {
            let area = watch.values_area().unwrap();
            watch.mouse(PointerKind::ScrollUp, (area.x + 9, area.y + 1));
        }
        watch.stops(&program);
        // The click before was none, so this is no double click.
        let edge = edge_of(&watch, "b");
        watch.mouse(PointerKind::Down(LEFT), edge);
        watch.drag_to((edge.0, edge.1 + 1), &program);
        watch.let_go((edge.0, edge.1 + 1), &program);
        assert_eq!(watch.entry("b").height, 6, "{notches}");
    }
    // What was moved only a little is there at once, and so is its edge.
    let mut watch = scrolled_far(&program, 1);
    assert_eq!(scroll(&watch), 3);
    let (x, y) = edge_of(&watch, "b");
    watch.mouse(PointerKind::Down(LEFT), (x, y));
    watch.drag_to((x, y + 1), &program);
    assert_eq!(watch.entry("b").height, 6);
}

/// The values came since the last drawing, but the user saw the screen before that.
#[test]
fn an_edge_that_was_not_drawn_there_cannot_be_taken() {
    let program = with_rows(300, 300);
    let mut watch = scrolled_far(&program, 30);
    let (x, y) = edge_of(&watch, "b");
    let chosen = watch.chosen();
    watch.answers(&program);
    watch.look();
    watch.mouse(PointerKind::Down(LEFT), (x, y));
    watch.mouse(PointerKind::Drag(LEFT), (x, y + 1));
    assert_eq!(watch.chosen(), chosen);
    watch.mouse(PointerKind::Up(LEFT), (x, y + 1));
    assert_eq!(watch.chosen(), chosen);
}

/// An array that is short for a moment does not make the height that the user chose lower, however
/// long the button is down. Only another line of the mouse does.
#[test]
fn a_height_that_is_held_stays_while_the_array_is_short() {
    let program = with_rows(300, 3);
    for short in [0, 1, 3, 12, 16, 17, 18, 300] {
        for sideways in [false, true] {
            for waits in [0, 700] {
                let context = format!("{short} rows, {sideways}, {waits} ms");
                let mut watch = Watch::with_variables(&program);
                let from = watch.take(Bar::Edge, "b");
                let mut to = (from.0, from.1 + 12);
                watch.drag_to(to, &program);
                assert_eq!(watch.entry("b").height, 17);
                let now = with_rows(short, 3);
                watch.step(&now);
                assert_eq!(watch.entry("b").height, short.min(17), "{context}");
                if sideways {
                    to.0 += 5;
                    watch.drag_to(to, &now);
                }
                for _ in 0..waits / 20 {
                    watch.now += ms(20);
                    watch.look();
                    watch.stops(&now);
                }
                watch.let_go(to, &now);
                watch.mouse_leaves();
                assert_eq!(watch.entry("b").height, short.min(17), "{context}");
                watch.step(&program);
                assert_eq!(watch.entry("b").height, 17, "{context}");
            }
        }
    }
    // The mouse moves the edge of a short array as well: that is what the user sees and wants.
    let mut watch = Watch::with_variables(&program);
    let from = watch.take(Bar::Edge, "b");
    watch.drag_to((from.0, from.1 + 12), &program);
    let short = with_rows(9, 3);
    watch.step(&short);
    watch.drag_to((from.0, from.1 + 2), &short);
    watch.let_go((from.0, from.1 + 2), &short);
    watch.step(&program);
    assert_eq!(watch.entry("b").height, 7);
}

/// The same while the edge is held at the end of the screen, where the height goes on by itself: it
/// stands still while the array is too short, and goes on from there.
#[test]
fn a_height_that_goes_on_stands_still_while_the_array_is_short() {
    let program = with_rows(900, 3);
    let short = with_rows(4, 3);
    let turn = |watch: &mut Watch, program: &Program, times: usize| {
        for _ in 0..times {
            watch.now += ms(20);
            watch.look();
            watch.stops(program);
        }
    };
    for is_released in [false, true] {
        for is_down in [true, false] {
            let mut watch = Watch::with_variables(&program);
            let area = watch.values_area().unwrap();
            let (x, _) = watch.take(Bar::Edge, "b");
            let bottom = (x, area.bottom() - 1);
            watch.drag_to(bottom, &program);
            turn(&mut watch, &program, 80);
            let mut at = bottom;
            if !is_down {
                at = (x, area.y);
                watch.drag_to(at, &program);
                turn(&mut watch, &program, 5);
            }
            let height = watch.entry("b").height;
            assert!(height > 40, "{height}");
            watch.step(&short);
            turn(&mut watch, &short, 100);
            assert_eq!(watch.entry("b").height, 4);
            if is_released {
                watch.let_go(at, &short);
                watch.mouse_leaves();
                watch.step(&program);
                assert_eq!(watch.entry("b").height, height, "{is_down}");
            } else {
                watch.step(&program);
                let now = watch.entry("b").height;
                assert!(now.abs_diff(height) <= 40, "{now} after {height}");
                turn(&mut watch, &program, 20);
                let then = watch.entry("b").height;
                assert!(if is_down { then > now } else { then < now }, "{then}");
            }
        }
    }
}

/// A window opens, and what was held is held no more: the height stands still behind it.
#[test]
fn a_window_that_opens_ends_a_drag() {
    let program = with_rows(900, 300);
    // The commands, the keys, and the question about another contest.
    for open in [':', '?', 'c'] {
        for (bar, name) in BARS {
            let context = format!("{open} {bar:?}");
            let mut watch = Watch::with_variables(&program);
            if bar == Bar::Page {
                watch.expand("b", &program);
            }
            let from = watch.take(bar, name);
            let area = watch.values_area().unwrap();
            let to = (from.0 + 4, area.bottom() - 1);
            watch.drag_to(to, &program);
            watch.now += ms(60);
            watch.look();
            watch.stops(&program);
            let chosen = watch.chosen();
            watch.input([char(open)]);
            assert!(watch.dialogs.is_open(&watch.app), "{context}");
            for _ in 0..30 {
                watch.now += ms(20);
                watch.look();
                watch.stops(&program);
                assert_eq!(watch.chosen(), chosen, "{context}");
            }
            // It is not held again, neither behind the window nor once that is closed.
            watch.drag_to((to.0 + 3, to.1 - 5), &program);
            assert_eq!(watch.chosen(), chosen, "{context}");
            watch.press(KeyCode::Escape);
            assert!(!watch.dialogs.is_open(&watch.app), "{context}");
            for at in [from, to] {
                watch.drag_to(at, &program);
                watch.now += ms(300);
                watch.look();
                watch.stops(&program);
                assert_eq!(watch.chosen(), chosen, "{context}");
            }
            watch.let_go(to, &program);
            assert_eq!(watch.chosen(), chosen, "{context}");
            watch.pull(Bar::Edge, "b", (0, -2), &program);
            assert_ne!(watch.chosen(), chosen, "{context}");
        }
    }
    // Without anything that is held, the mouse is where it was once the window is closed.
    let mut watch = Watch::with_variables(&program);
    let at = watch.thumb(Bar::Rows, "b");
    watch.mouse(PointerKind::Move, at);
    let before = watch.variables();
    assert!(before.iter().any(|line| line.starts_with("▼ b")));
    watch.press(char(':'));
    watch.draw();
    watch.press(KeyCode::Escape);
    assert_eq!(watch.variables(), before);
}

/// The screen stays at the stop before, because what came for the new one has nothing of the place
/// that the user wants. An array that is taken hold of there is not the one with the same name that
/// comes with the new stop.
#[test]
fn what_is_held_on_an_old_screen_is_not_what_comes_next() {
    let of = |n: u64, block| {
        let mut program = in_solve("solve", cells(300, 90), block);
        program.functions[1].1[0].1 = number(n);
        program
    };
    for (bar, name) in [(Bar::Edge, "g"), (Bar::Columns, "g"), (Bar::Rows, "g")] {
        for (block, is_same) in [("", true), ("1", false)] {
            let context = format!("{bar:?} {block}");
            let mut watch = Watch::with_variables(&of(0, ""));
            let first = watch.last().views.borrow().len() as u64;
            // Far away from where everything begins.
            let rail = watch.thumb(Bar::Rows, name);
            for _ in 0..60 {
                watch.now += ms(20);
                watch.mouse(PointerKind::ScrollDown, rail);
            }
            watch.stops(&of(0, ""));
            assert_eq!(watch.rows(name).start, 180);
            watch.now += GAP;
            watch.stops(&of(0, ""));
            let at = watch.thumb(bar, name);

            watch.goes_on();
            watch.now += ms(5);
            watch.stops_without_values();
            watch.answers_to(first, &of(1, block));
            watch.look();
            assert!(watch.variables().iter().any(|line| line.contains("n = 0")));
            watch.mouse(PointerKind::Down(LEFT), at);
            watch.now += ms(210);
            watch.look();
            assert!(watch.variables().iter().any(|line| line.contains("n = 1")));
            // Nothing else came: only the screen is another one now.
            let chosen = watch.chosen();
            watch.mouse(PointerKind::Drag(LEFT), (at.0 + 4, at.1 + 4));
            assert_eq!(watch.chosen() != chosen, is_same, "{context}");
            let chosen = watch.chosen();
            watch.stops(&of(1, block));
            watch.drag_to((at.0 + 6, at.1 + 6), &of(1, block));
            assert_eq!(watch.chosen() != chosen, is_same, "{context}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The wheel, and what stands out.

/// What moved, from what the user chose: `b rows`, `b columns`, `the page`, or `the details`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Places {
    arrays: Vec<(String, u64, u64)>,
    page: usize,
    details: usize,
}

impl Places {
    fn of(watch: &Watch) -> Self {
        let drawn = watch.app.debug_values().last_drawn().unwrap();
        let place = |name: &&str| {
            let entry = drawn.entry(&variable("main", name))?;
            let start = |shown: &Range<u64>| shown.start;
            Some((
                (*name).to_owned(),
                start(&entry.rows.shown),
                start(&entry.columns.shown),
            ))
        };
        Self {
            arrays: ["a", "e", "b", "c", "d"].iter().filter_map(place).collect(),
            page: drawn.scroll(),
            details: watch.app.detail_scroll(),
        }
    }

    fn moved_to(&self, now: &Self) -> Vec<String> {
        let mut moved = Vec::new();
        if self.page != now.page {
            moved.push("the page".to_owned());
        }
        if self.details != now.details {
            moved.push("the details".to_owned());
        }
        if self.page == now.page {
            for ((name, rows, columns), (_, now_rows, now_columns)) in
                self.arrays.iter().zip(&now.arrays)
            {
                if rows != now_rows {
                    moved.push(format!("{name} rows"));
                }
                if columns != now_columns {
                    moved.push(format!("{name} columns"));
                }
            }
        }
        moved
    }
}

impl Watch {
    /// The bar that stands out, as [`Places`] names what it moves.
    fn bright(&self) -> Option<String> {
        self.app.debug_values().bright_bar()
    }

    /// The array that has its bars on the screen.
    fn with_bars(&mut self) -> Option<String> {
        let lines = self.variables();
        let mut found = lines.iter().filter_map(|line| line.strip_prefix("▼ "));
        found
            .next()
            .map(|line| line.chars().take(1).collect::<String>())
    }

    /// The answer that came is the last one.
    fn nothing_follows(&self) {
        let session = self.last();
        if let Some(snapshot) = &mut *session.values.borrow_mut() {
            snapshot.is_answered = true;
        }
    }

    /// One turn of the wheel without a move of the mouse, and what it moved.
    fn turn_at(&mut self, at: (u16, u16), program: &Program) -> Vec<String> {
        let before = Places::of(self);
        self.wheel(PointerKind::ScrollDown, at, program);
        before.moved_to(&Places::of(self))
    }
}

fn beside(before: &[&'static str]) -> Program {
    let more = before.iter().map(|name| (*name, cells(5, 9)));
    let arrays = ["b", "c", "d"].map(|name| (name, cells(300, 9)));
    Program::main([("n", number(0))].into_iter().chain(more).chain(arrays))
}

/// The wheel stood still, and a step brought the bar of another array to the mouse. The wheel is
/// still for the first one, as long as the mouse stays there. So the other one does not stand out.
#[test]
fn a_bar_that_a_step_brings_does_not_stand_out_for_the_wheel() {
    let (before, after) = (beside(&[]), beside(&["e"]));
    let mut watch = Watch::with_variables(&before);
    let at = watch.thumb(Bar::Rows, "c");
    watch.mouse(PointerKind::Move, at);
    assert_eq!(watch.bright().as_deref(), Some("c rows"));
    assert_eq!(watch.turn_at(at, &before), ["c rows"]);
    assert_eq!(watch.bright().as_deref(), Some("c rows"));
    for waits in [0, 100, 3000] {
        watch.now += ms(waits);
        watch.look();
        watch.step(&after);
        let area = watch.values_area().unwrap();
        let rail = watch.entry("b").rail;
        assert!(rail.contains(&usize::from(at.1 - area.y)), "{rail:?}");
        assert_eq!((watch.bright(), watch.with_bars()), (None, None));
        watch.now += ms(3000);
        watch.look();
        assert_eq!((watch.bright(), watch.with_bars()), (None, None));
        assert_eq!(watch.turn_at(at, &after), ["c rows"], "{waits}");
        assert_eq!((watch.bright(), watch.with_bars()), (None, None));
        // It is there again, and so are its bars.
        watch.step(&before);
        assert_eq!(watch.bright().as_deref(), Some("c rows"));
    }
    // The mouse makes the other one the target, and it stands out at once.
    watch.now += ms(3000);
    watch.look();
    watch.step(&after);
    assert_eq!(watch.bright(), None);
    let next = (at.0, at.1 + 1);
    watch.mouse(PointerKind::Move, next);
    assert_eq!(watch.bright().as_deref(), Some("b rows"));
    assert_eq!(watch.with_bars().as_deref(), Some("b"));
    assert_eq!(watch.turn_at(next, &after), ["b rows"]);
}

/// The wheel turned while the mouse went to another place. Once it stood still there it is for what is
/// there, and that stands out from then on without a move of the mouse. Meanwhile nothing does that
/// the wheel does not move.
#[test]
fn the_wheel_that_stood_still_is_for_what_is_at_the_mouse() {
    // More than fits on the screen, so that the page can move as well.
    let arrays = ["p", "q", "b", "c", "r", "s", "t", "u"];
    let program = Program::main(arrays.map(|name| (name, cells(300, 100))));
    let names = [
        "the details",
        "the page",
        "b rows",
        "b columns",
        "c rows",
        "c columns",
    ];
    let mut came = 0;
    for from in names {
        for to in names.into_iter().filter(|to| *to != from) {
            for quick in [40, 240] {
                let context = format!("{from} -> {to}, {quick} ms");
                let mut watch = Watch::with_variables(&program);
                (watch.last()).write(crate::debugger::Stream::Stdout, "7\n".repeat(300));
                watch.now += GAP;
                watch.stops(&program);
                let place = |watch: &Watch, name: &str| {
                    let (area, detail) = (watch.values_area().unwrap(), watch.info.detail_area);
                    let (array, part) = name.split_once(' ').unwrap();
                    match part {
                        "rows" => {
                            let rail = watch.entry(array).rail;
                            (area.right() - 2, area.y + rail.start as u16 + 1)
                        }
                        "columns" => {
                            let entry = watch.entry(array);
                            let head = area.y + entry.head.unwrap() as u16;
                            (area.x + entry.bar.start as u16 + 5, head)
                        }
                        "page" => (area.x + 9, area.y),
                        _ => (detail.x + 5, area.y + 20),
                    }
                };
                let start = place(&watch, from);
                watch.mouse(PointerKind::Move, start);
                for _ in 0..2 {
                    watch.now += ms(100);
                    assert_eq!(watch.turn_at(start, &program), [from], "{context}");
                }
                // Where the page moved, the place is another one now.
                let end = place(&watch, to);
                watch.now += ms(quick);
                watch.look();
                watch.mouse(PointerKind::Move, end);
                watch.draw();
                assert_eq!(watch.bright(), None, "{context}");
                assert_eq!(watch.turn_at(end, &program), [from], "{context}");
                assert_eq!(watch.bright(), None, "{context}");
                // Only the array that the wheel moves has its bars, if any.
                if let Some(name) = watch.with_bars() {
                    assert!(from.starts_with(&name), "{context}: {name}");
                }
                let to = if from == "the page" {
                    // The place went on with it, and another one is at the mouse.
                    let Some(there) = watch.app.debug_values().bar_at(end) else {
                        continue;
                    };
                    came += 1;
                    there
                } else {
                    to.to_owned()
                };
                let bar = |name: &str| {
                    let is_bar = name.ends_with("rows") || name.ends_with("columns");
                    is_bar.then(|| name.to_owned())
                };
                // Just before it counts as still, and then without any move of the mouse.
                watch.now += ms(249);
                watch.look();
                watch.draw();
                assert_eq!(watch.bright(), None, "{context}");
                watch.now += ms(1);
                let looks = watch.look();
                let has_bars = watch.with_bars().is_some();
                assert_eq!(watch.bright(), bar(&to), "{context}");
                assert!(looks || !has_bars, "{context}: it is drawn");
                watch.now += ms(3000);
                watch.look();
                for _ in 0..2 {
                    assert_eq!(watch.turn_at(end, &program), [&*to], "{context}");
                    assert_eq!(watch.bright(), bar(&to), "{context}");
                    watch.now += ms(100);
                }
            }
        }
    }
    assert!(came > 0, "no bar came to the mouse with the page");
}

/// A turn to the side at the rail of an array moves its columns, so the rail does not stand out then. It
/// does again once the wheel stands still, without a move of the mouse, because a turn up or down is
/// for the rows.
#[test]
fn a_rail_stands_out_again_after_a_turn_to_the_side() {
    let program = with_rows(300, 300);
    let mut watch = Watch::with_variables(&program);
    let at = watch.thumb(Bar::Rows, "b");
    watch.mouse(PointerKind::Move, at);
    assert_eq!(watch.bright().as_deref(), Some("b rows"));
    for _ in 0..3 {
        let first = watch.columns("b").start;
        for _ in 0..2 {
            watch.now += ms(100);
            watch.wheel(PointerKind::ScrollRight, at, &program);
            assert_eq!(watch.bright(), None);
            assert_eq!(watch.with_bars().as_deref(), Some("b"));
        }
        assert!(watch.columns("b").start > first);
        watch.now += ms(249);
        watch.look();
        watch.draw();
        assert_eq!(watch.bright(), None);
        watch.now += ms(1);
        assert!(watch.look(), "it is drawn");
        assert_eq!(watch.bright().as_deref(), Some("b rows"));
        watch.now += ms(3000);
        assert!(!watch.look());
    }
    assert_eq!(watch.turn_at(at, &program), ["b rows"]);
    assert_eq!(watch.bright().as_deref(), Some("b rows"));
}

/// The time after which the wheel is for something else does not make the columns narrow: that comes
/// 0.4 seconds after the last turn, once, and moves nothing of the array that stands out by then.
#[test]
fn another_target_leaves_the_clock_of_the_columns_alone() {
    let program = uneven();
    let mut watch = Watch::with_variables(&program);
    let rail = |watch: &Watch, name: &str| {
        let area = watch.values_area().unwrap();
        let rail = watch.entry(name).rail;
        (area.right() - 2, area.y + rail.start as u16 + 1)
    };
    let (b, c) = (rail(&watch, "b"), rail(&watch, "c"));
    watch.mouse(PointerKind::Move, b);
    for _ in 0..12 {
        watch.now += ms(60);
        assert_eq!(watch.turn_at(b, &program), ["b rows"]);
    }
    let wide = Look::total(&watch, "b");
    let (first, other) = (watch.columns("b").start, watch.entry("c"));
    // The mouse is on the way to `c` with the last turn.
    watch.now += ms(60);
    assert_eq!(watch.turn_at(c, &program), ["b rows"]);
    assert_eq!(watch.bright(), None);
    let wide = Look::total(&watch, "b").max(wide);
    for (after, is_bright, is_wide) in [
        (240, false, true),
        (260, true, true),
        (390, true, true),
        (410, true, false),
        (900, true, false),
    ] {
        let since = [240, 260, 390, 410, 900];
        let at = since.iter().position(|it| *it == after).unwrap();
        watch.now += ms(after - if at == 0 { 0 } else { since[at - 1] });
        watch.look();
        watch.stops(&program);
        assert_eq!(watch.bright().is_some(), is_bright, "{after}");
        assert_eq!(Look::total(&watch, "b") == wide, is_wide, "{after}");
        assert_eq!(watch.columns("b").start, first, "{after}");
        assert_eq!(watch.entry("c").columns, other.columns, "{after}");
        assert_eq!(watch.entry("c").widths, other.widths, "{after}");
    }
    assert_eq!(watch.turn_at(c, &program), ["c rows"]);
}

/// On the way of the page the rail of an array comes below the mouse. However long the wheel stood
/// still, it goes on with the page, also where that array has rows to go to.
#[test]
fn the_page_goes_on_over_a_rail_after_a_pause() {
    let program = beside(&[]);
    let mut watch = Watch::with_variables(&program);
    watch.size.1 = 22;
    watch.stops(&program);
    let (_, y) = watch.thumb(Bar::Edge, "b");
    let at = (watch.values_area().unwrap().right() - 2, y);
    let mut rails = 0;
    for _ in 0..4 {
        watch.now += ms(600);
        watch.look();
        let is_on_rail = |watch: &Watch, name: &str| {
            let area = watch.values_area().unwrap();
            let drawn = watch.app.debug_values().last_drawn().unwrap();
            let entry = drawn.entry(&variable("main", name));
            entry.is_some_and(|entry| entry.rail.contains(&usize::from(at.1 - area.y)))
        };
        let on_rail = ["b", "c", "d"].iter().any(|name| is_on_rail(&watch, name));
        assert_eq!(watch.bright(), None);
        let moved = watch.turn_at(at, &program);
        if moved.is_empty() {
            break;
        }
        assert_eq!(moved, ["the page"]);
        rails += usize::from(on_rail);
    }
    assert!(rails > 0);
}

/// Arrays one below the other, more than fit on the screen.
fn many_tables() -> Program {
    let arrays = ["p", "q", "b", "c", "r", "s", "t", "u"];
    Program::main(arrays.map(|name| (name, cells(300, 100))))
}

/// How a mouse slips on the way of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slip {
    /// Between two reports of a slow wheel.
    Slow,
    /// While the wheel turns fast. Then it gets slow.
    Fast,
    /// The report of the wheel itself comes from the other cell.
    WithTheWheel,
}

impl Watch {
    /// The time goes by as in the loop, with what was asked for.
    fn waits(&mut self, most: u64, program: &Program) {
        let mut left = most;
        while left > 0 {
            let by = left.min(240);
            left -= by;
            self.now += ms(by);
            self.look();
            self.stops(program);
        }
    }
}

/// The page is turned slowly, and the hand is not quite still. The page goes on, whatever bar is at the
/// mouse by then, and that does not stand out.
#[test]
fn a_hand_that_slips_does_not_stop_the_page() {
    let program = many_tables();
    let mut passed = 0;
    let mut turned = 0;
    for (at, slip) in [Slip::Slow, Slip::Fast, Slip::WithTheWheel]
        .into_iter()
        .enumerate()
    {
        for line in (at as u16..40).step_by(3) {
            for (of, right) in [2, 4, 40].into_iter().enumerate() {
                let by = [(0, 1), (1, 0), (3, -1), (-3, 1), (0, -1), (-1, 0)];
                let by: (i16, i16) = by[(usize::from(line) / 3 + of) % 6];
                let pause = [300, 600, 990][(usize::from(line) + of) % 3];
                let mut watch = Watch::with_variables(&program);
                let area = watch.values_area().unwrap();
                let from = (area.right() - right, area.y + line);
                let to = (
                    from.0.saturating_add_signed(by.0),
                    from.1.saturating_add_signed(by.1),
                );
                if !area.contains(from.into()) || !area.contains(to.into()) {
                    continue;
                }
                watch.mouse(PointerKind::Move, from);
                if watch.turn_at(from, &program) != ["the page"] {
                    continue;
                }
                turned += 1;
                let mut now = from;
                for turn in 0..5 {
                    let context = format!("{slip:?}, {from:?} to {to:?}, {pause} ms, turn {turn}");
                    let wait = if slip == Slip::Fast && turn < 2 {
                        80
                    } else {
                        pause
                    };
                    watch.waits(wait - 40, &program);
                    if turn == 1 {
                        now = to;
                        if slip != Slip::WithTheWheel {
                            watch.mouse(PointerKind::Move, now);
                        }
                    }
                    watch.waits(40, &program);
                    watch.draw();
                    let is_there = watch.app.debug_values().is_mouse_at(now);
                    let bar = watch.app.debug_values().bar_at(now).filter(|_| is_there);
                    if bar.is_some() {
                        passed += 1;
                        assert_eq!(watch.bright(), None, "{context}");
                    }
                    assert_eq!(watch.turn_at(now, &program), ["the page"], "{context}");
                }
            }
        }
    }
    assert!(turned > 60 && passed > 40, "{turned} {passed}");
}

/// Many small slips one after the other are none of them another place, with a slow wheel and with one
/// that never stands still.
#[test]
fn a_hand_that_drifts_does_not_stop_the_page() {
    let program = many_tables();
    for (pause, each) in [(600, 1), (300, 1), (30, 10)] {
        let mut watch = Watch::with_variables(&program);
        let area = watch.values_area().unwrap();
        let mut at = (area.right() - 2, area.y);
        watch.mouse(PointerKind::Move, at);
        // The rows of the first array are not what it begins with.
        assert_eq!(watch.app.debug_values().bar_at(at), None);
        let mut passed = 0;
        for turn in 0..12 * each {
            watch.waits(pause, &program);
            if turn % each == each - 1 {
                at.1 += 1;
                watch.mouse(PointerKind::Move, at);
            }
            // At the end of the page nothing moves any more.
            let moved = watch.turn_at(at, &program);
            assert!(
                moved.is_empty() || moved == ["the page"],
                "{pause}: {moved:?}"
            );
            passed += usize::from(watch.app.debug_values().bar_at(at).is_some());
        }
        assert!(passed > 0, "{pause}");
        // It stands still at the last place, however long: that is where it is now.
        loop {
            watch.waits(600, &program);
            watch.wheel(PointerKind::ScrollUp, at, &program);
            if watch.app.debug_values().bar_at(at).is_some() {
                break;
            }
        }
        watch.waits(3000, &program);
        assert_eq!(watch.bright(), None);
    }
}

/// The wheel sends many reports, and the mouse goes to another place meanwhile, a little with each of
/// them. Once it stands still there the wheel is for what is there, as after one large move.
#[test]
fn a_mouse_that_goes_away_step_by_step_is_at_another_place() {
    let program = many_tables();
    for (gap, step) in [(10, 1), (10, 2), (10, 3), (16, 3), (40, 3), (60, 3)] {
        for from in ["the details", "the page"] {
            let context = format!("{from}, {step} columns each {gap} ms");
            let mut watch = Watch::with_variables(&program);
            (watch.last()).write(crate::debugger::Stream::Stdout, "7\n".repeat(2000));
            watch.waits(600, &program);
            let area = watch.values_area().unwrap();
            let rail = area.y + watch.entry("b").rail.start as u16 + 1;
            let end = (area.right() - 2, rail);
            let mut at = match from {
                "the details" => (watch.info.detail_area.x + 5, rail),
                _ => (area.x + 9, rail),
            };
            watch.mouse(PointerKind::Move, at);
            // Turns up do nothing at the top, so that `b` stays there.
            let up = PointerKind::ScrollUp;
            watch.wheel(up, at, &program);
            while at != end {
                watch.now += ms(gap);
                at.0 = (at.0 + step).min(end.0);
                watch.mouse(PointerKind::Move, at);
                watch.wheel(up, at, &program);
            }
            watch.draw();
            assert_eq!(watch.bright(), None, "{context}");
            watch.now += ms(249);
            watch.look();
            assert_eq!(watch.bright(), None, "{context}");
            watch.now += ms(1);
            watch.look();
            assert_eq!(watch.bright().as_deref(), Some("b rows"), "{context}");
            assert_eq!(watch.turn_at(end, &program), ["b rows"], "{context}");
        }
    }
}

/// How far and how long a slip is none: up to 3 columns and 1 line, for less than a second. After that
/// the wheel is for what is at the mouse, which stands out without a move.
#[test]
fn a_slip_is_small_and_soon() {
    let program = many_tables();
    let cases = [
        ((-1, 0), 1000),
        ((-3, 0), 1000),
        ((0, 1), 1000),
        ((-3, 1), 1000),
        ((-4, 0), 250),
        ((0, 2), 250),
        ((-1, 2), 250),
        ((-4, 1), 250),
    ];
    for ((x, y), time) in cases {
        let context = format!("{x} columns, {y} lines");
        let mut watch = Watch::with_variables(&program);
        let area = watch.values_area().unwrap();
        let entry = watch.entry("b");
        // From what is for the page to where the bar beside the name begins.
        let to = (
            area.x + entry.bar.start as u16,
            area.y + entry.head.unwrap() as u16,
        );
        let from = (to.0.saturating_add_signed(x), to.1 + y);
        let bars = [from, to].map(|at| watch.app.debug_values().bar_at(at));
        assert_eq!(bars, [None, Some("b columns".into())], "{context}");
        // At the top nothing moves up any more, so everything stays where it is.
        watch.mouse(PointerKind::Move, from);
        watch.wheel(PointerKind::ScrollUp, from, &program);
        watch.now += ms(20);
        watch.mouse(PointerKind::Move, to);
        watch.draw();
        assert_eq!(watch.bright(), None, "{context}");
        watch.waits(time - 21, &program);
        watch.draw();
        assert_eq!(watch.bright(), None, "{context}");
        watch.now += ms(1);
        assert!(watch.look(), "{context}: it is drawn");
        assert_eq!(watch.bright().as_deref(), Some("b columns"), "{context}");
        watch.waits(3000, &program);
        assert_eq!(watch.turn_at(to, &program), ["b columns"], "{context}");
    }
}

/// The bar of the page is right beside the rails, and a rail ends one line above what is for the page. A
/// mouse that went there from a bar that the wheel moved is for that bar for a second, which shows that
/// it does not stand out. Then it is for what is there, also if the wheel turned there meanwhile.
#[test]
fn what_is_right_beside_a_bar_waits_for_a_second() {
    let program = many_tables();
    let start = |name: &str| {
        let mut watch = Watch::with_variables(&program);
        let area = watch.values_area().unwrap();
        let entry = watch.entry("b");
        let rail = (area.right() - 2, area.y + entry.rail.end as u16 - 1);
        let bar = (
            area.x + entry.bar.start as u16 + 5,
            area.y + entry.head.unwrap() as u16,
        );
        let (what, from, to) = match name {
            "the bar of the page" => ("b rows", rail, (area.right(), rail.1)),
            "the line below the rail" => ("b rows", rail, (rail.0, rail.1 + 1)),
            "the row below the name" => ("b columns", bar, (bar.0, bar.1 + 1)),
            _ => ("b columns", bar, (bar.0, bar.1 - 1)),
        };
        watch.mouse(PointerKind::Move, from);
        for _ in 0..2 {
            assert_eq!(watch.turn_at(from, &program), [what], "{name}");
            watch.waits(60, &program);
        }
        watch.mouse(PointerKind::Move, to);
        watch.draw();
        assert_eq!(watch.bright(), None, "{name}");
        (watch, what, to)
    };
    for name in [
        "the bar of the page",
        "the line below the rail",
        "the row below the name",
        "the line above the name",
    ] {
        let page = (name == "the bar of the page").then_some("the page");
        // It turns again within the second.
        for waits in [100, 300, 900] {
            let (mut watch, what, to) = start(name);
            watch.waits(waits, &program);
            watch.draw();
            assert_eq!(watch.bright(), None, "{name}, {waits} ms");
            assert_eq!(watch.turn_at(to, &program), [what], "{name}, {waits} ms");
            watch.waits(300, &program);
            assert_eq!(watch.turn_at(to, &program), [what], "{name}, {waits} ms");
            watch.waits(999, &program);
            watch.draw();
            assert_eq!(watch.bright(), None, "{name}, {waits} ms");
            watch.now += ms(1);
            watch.look();
            watch.draw();
            assert_eq!(watch.bright().as_deref(), page, "{name}, {waits} ms");
            assert_eq!(watch.turn_at(to, &program), ["the page"], "{name}");
        }
        // It does not.
        let (mut watch, _, to) = start(name);
        watch.waits(939, &program);
        watch.draw();
        assert_eq!(watch.bright(), None, "{name}");
        watch.now += ms(1);
        watch.look();
        watch.draw();
        assert_eq!(watch.bright().as_deref(), page, "{name}");
        assert_eq!(watch.turn_at(to, &program), ["the page"], "{name}");
        assert_eq!(watch.bright().as_deref(), page, "{name}");
    }
}

/// The same is true where something else than bars is side by side: the details and the variables, and a
/// line without anything that moves to the side and an array. None of them comes to the mouse by
/// itself, so the wheel does not stay with the first one because it turned beside it.
#[test]
fn what_is_right_beside_something_else_waits_for_a_second() {
    use PointerKind::{ScrollDown, ScrollRight};
    let arrays = ["b", "c", "d", "p", "q", "r", "s", "t"].map(|name| (name, cells(300, 100)));
    let program = Program::main([("n", number(0))].into_iter().chain(arrays));
    let start = |kind: PointerKind, from: &str, to: &str| {
        let mut watch = Watch::with_variables(&program);
        (watch.last()).write(crate::debugger::Stream::Stdout, "7\n".repeat(2000));
        watch.waits(600, &program);
        let area = watch.values_area().unwrap();
        let entry = watch.entry("b");
        let head = area.y + entry.head.unwrap() as u16;
        let place = |name: &str| match name {
            "the details" => (area.x - 2, head),
            "the page" => (area.x + 1, head),
            "b columns" if from == "the details" => (area.x + 1, head),
            "b columns" => (area.x + entry.bar.start as u16 + 5, head),
            _ => (area.x + entry.bar.start as u16 + 5, head - 1),
        };
        let (from, to) = (place(from), place(to));
        watch.mouse(PointerKind::Move, from);
        for _ in 0..2 {
            watch.wheel(kind, from, &program);
            watch.waits(60, &program);
        }
        watch.mouse(PointerKind::Move, to);
        (watch, to)
    };
    for (kind, from, to) in [
        (ScrollDown, "the details", "the page"),
        (ScrollDown, "the page", "the details"),
        (ScrollRight, "the line above b", "b columns"),
        (ScrollRight, "b columns", "the line above b"),
        (ScrollRight, "the details", "b columns"),
    ] {
        let turn = |watch: &mut Watch, at| {
            let before = Places::of(watch);
            watch.wheel(kind, at, &program);
            before.moved_to(&Places::of(watch))
        };
        // The details and the line above do not move to the side.
        let moved = |name: &str| match (kind, name) {
            (ScrollRight, "the details" | "the line above b") => Vec::new(),
            _ => vec![name.to_owned()],
        };
        // It turns again within the second.
        for waits in [100, 300, 900] {
            let context = format!("{kind:?}, {from} -> {to}, {waits} ms");
            let (mut watch, at) = start(kind, from, to);
            for waits in [waits, 300, 999] {
                watch.waits(waits, &program);
                assert_eq!(turn(&mut watch, at), moved(from), "{context}");
            }
            for _ in 0..2 {
                watch.waits(1000, &program);
                assert_eq!(turn(&mut watch, at), moved(to), "{context}");
            }
        }
        // It does not.
        let (mut watch, at) = start(kind, from, to);
        watch.waits(940, &program);
        assert_eq!(turn(&mut watch, at), moved(to), "{from} -> {to}");
    }
}

/// Small slips along the bar of an array do not add up: a slip off its end is still a small one.
#[test]
fn a_hand_that_drifts_along_a_bar_keeps_the_array() {
    let program = many_tables();
    for pause in [300, 600, 990] {
        for bar in ["b rows", "b columns"] {
            let mut watch = Watch::with_variables(&program);
            let area = watch.values_area().unwrap();
            let entry = watch.entry("b");
            // Each place, and whether the bar is there.
            let places = if bar == "b rows" {
                let (x, first) = (area.right() - 2, area.y + entry.rail.start as u16);
                let line = |line: u16| ((x, first + line), line < 5);
                // The last one is the line below the rail.
                [1, 2, 3, 4, 5, 5].map(line)
            } else {
                let (x, y) = (
                    area.x + entry.bar.start as u16 + 5,
                    area.y + entry.head.unwrap() as u16,
                );
                let at = |(right, line): (u16, u16)| ((x + right, y + line), line == 0);
                [(0, 0), (3, 0), (6, 0), (9, 0), (12, 1), (12, 1)].map(at)
            };
            for (turn, (at, is_there)) in places.into_iter().enumerate() {
                let context = format!("{bar}, {pause} ms, turn {turn}");
                watch.mouse(PointerKind::Move, at);
                let there = watch.app.debug_values().bar_at(at);
                assert_eq!(there.as_deref() == Some(bar), is_there, "{context}");
                assert_eq!(watch.turn_at(at, &program), [bar], "{context}");
                watch.waits(pause, &program);
            }
        }
    }
}

/// Whoever reads for a while and did not move the mouse goes on with the page, whatever array came to
/// the mouse, also at a place to which the mouse slipped before the last turn. The same is true for an
/// array.
#[test]
fn a_long_pause_changes_nothing_at_the_same_place() {
    let program = many_tables();
    let mut passed = 0;
    for slips in [false, true] {
        for line in 0..12 {
            let mut watch = Watch::with_variables(&program);
            let area = watch.values_area().unwrap();
            let mut at = (area.right() - 2, area.y + line);
            watch.mouse(PointerKind::Move, at);
            if watch.turn_at(at, &program) != ["the page"] {
                continue;
            }
            if slips {
                watch.waits(300, &program);
                at.1 += 1;
                watch.mouse(PointerKind::Move, at);
                assert_eq!(watch.turn_at(at, &program), ["the page"]);
            }
            for pause in [1000, 1500, 3000] {
                watch.waits(pause, &program);
                watch.draw();
                passed += usize::from(watch.app.debug_values().bar_at(at).is_some());
                assert_eq!(watch.bright(), None, "{slips}, line {line}");
                assert_eq!(
                    watch.turn_at(at, &program),
                    ["the page"],
                    "{slips}, line {line}"
                );
            }
        }
    }
    assert!(passed > 10, "{passed}");
    let mut watch = Watch::with_variables(&program);
    let at = watch.thumb(Bar::Rows, "b");
    watch.mouse(PointerKind::Move, at);
    for pause in [0, 1000, 3000] {
        watch.waits(pause, &program);
        assert_eq!(watch.bright().as_deref(), Some("b rows"));
        assert_eq!(watch.turn_at(at, &program), ["b rows"]);
    }
}

/// So many that no turn reaches the end of the page.
fn a_long_page() -> Program {
    let names = [
        "f", "g", "h", "i", "j", "k", "l", "m", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x",
    ];
    Program::main(names.map(|name| (name, cells(300, 100))))
}

/// The wheel turns for long without a pause, and the hand drifts by some lines meanwhile. None of that
/// is another place when it stands still.
#[test]
fn a_hand_that_drifts_during_a_long_turn_does_not_stop_the_page() {
    let program = a_long_page();
    let mut passed = 0;
    for line in [3, 4, 8, 9, 14] {
        for pause in [300, 3000] {
            let mut watch = Watch::with_variables(&program);
            let area = watch.values_area().unwrap();
            let mut at = (area.right() - 2, area.y + line);
            watch.mouse(PointerKind::Move, at);
            if watch.app.debug_values().bar_at(at).is_some() {
                continue;
            }
            for report in 0..23 {
                if report > 0 {
                    watch.waits(60, &program);
                }
                if [5, 10, 15, 20].contains(&report) {
                    at.1 += 1;
                    watch.mouse(PointerKind::Move, at);
                }
                assert_eq!(watch.turn_at(at, &program), ["the page"], "line {line}");
            }
            watch.waits(pause, &program);
            watch.draw();
            passed += usize::from(watch.app.debug_values().bar_at(at).is_some());
            assert_eq!(watch.bright(), None, "line {line}, {pause} ms");
            let moved = watch.turn_at(at, &program);
            assert_eq!(moved, ["the page"], "line {line}, {pause} ms");
        }
    }
    assert!(passed > 0);
}

/// The hand slips right before the wheel stands still, and the mouse stays there. Whoever reads for a
/// while then goes on with the page, whatever array came to the mouse.
#[test]
fn a_slip_at_the_end_of_a_turn_does_not_stop_the_page() {
    let program = a_long_page();
    let mut passed = 0;
    // How many reports, how fast they come, and with which one from the end the mouse slips.
    for (reports, gap, from_end) in [
        (2, 60, 0),
        (3, 60, 0),
        (3, 60, 1),
        (12, 60, 0),
        (20, 16, 0),
        (20, 16, 6),
        (2, 249, 0),
    ] {
        for slip in [(-1, 0), (0, 1), (-3, 1)] {
            for line in [3, 4, 8, 9, 14] {
                let context = format!("{reports}, {gap} ms, {from_end}, {slip:?}, line {line}");
                let mut watch = Watch::with_variables(&program);
                let area = watch.values_area().unwrap();
                let mut at = (area.right() - 2, area.y + line);
                watch.mouse(PointerKind::Move, at);
                if watch.app.debug_values().bar_at(at).is_some() {
                    continue;
                }
                for report in 0..reports {
                    if report > 0 {
                        watch.waits(gap, &program);
                    }
                    if report + from_end + 1 == reports {
                        at = (
                            at.0.saturating_add_signed(slip.0),
                            at.1.saturating_add_signed(slip.1),
                        );
                        watch.mouse(PointerKind::Move, at);
                    }
                    assert_eq!(watch.turn_at(at, &program), ["the page"], "{context}");
                }
                // The first pause has to be long: a turn after a short one is at that place as well.
                for pause in [1000, 3000] {
                    watch.waits(pause, &program);
                    watch.draw();
                    if pause == 1000 {
                        passed += usize::from(watch.app.debug_values().bar_at(at).is_some());
                    }
                    assert_eq!(watch.bright(), None, "{context}, {pause} ms");
                    let moved = watch.turn_at(at, &program);
                    assert_eq!(moved, ["the page"], "{context}, {pause} ms");
                }
            }
        }
    }
    assert!(passed > 20, "{passed}");
}

/// The same with a slip along the bar of an array. A step that comes at once brings another array to the
/// mouse, and it does not begin to move.
#[test]
fn a_slip_at_the_end_of_a_turn_does_not_leave_the_array() {
    let (before, after) = (beside(&[]), beside(&["e"]));
    for step in [0, 100, 300, 1500] {
        let mut watch = Watch::with_variables(&before);
        let mut at = watch.thumb(Bar::Rows, "c");
        watch.mouse(PointerKind::Move, at);
        assert_eq!(watch.turn_at(at, &before), ["c rows"]);
        watch.waits(60, &before);
        at.1 += 1;
        watch.mouse(PointerKind::Move, at);
        let bar = watch.app.debug_values().bar_at(at);
        assert_eq!(bar.as_deref(), Some("c rows"));
        assert_eq!(watch.turn_at(at, &before), ["c rows"]);
        watch.waits(step, &before);
        watch.step(&after);
        watch.waits(3000, &after);
        watch.draw();
        let bar = watch.app.debug_values().bar_at(at);
        assert_eq!(bar.as_deref(), Some("b rows"), "{step} ms");
        assert_eq!(watch.bright(), None, "{step} ms");
        assert_eq!(watch.turn_at(at, &after), ["c rows"], "{step} ms");
    }
}

/// A slip keeps what the wheel is for, and does not keep the columns wide for longer: they get narrow
/// once, 0.4 seconds after the last turn.
#[test]
fn a_slip_leaves_the_clock_of_the_columns_alone() {
    let program = uneven();
    let mut watch = Watch::with_variables(&program);
    let area = watch.values_area().unwrap();
    let mut at = (
        area.right() - 2,
        area.y + watch.entry("b").rail.start as u16 + 1,
    );
    watch.mouse(PointerKind::Move, at);
    let mut wide = 0;
    for _ in 0..12 {
        watch.waits(60, &program);
        assert_eq!(watch.turn_at(at, &program), ["b rows"]);
        wide = Look::total(&watch, "b").max(wide);
    }
    let (first, other) = (watch.columns("b").start, watch.entry("c"));
    at.1 += 1;
    watch.mouse(PointerKind::Move, at);
    let mut since = 0;
    for (after, is_wide) in [(260, true), (390, true), (410, false), (900, false)] {
        watch.waits(after - since, &program);
        since = after;
        assert_eq!(Look::total(&watch, "b") == wide, is_wide, "{after}");
        assert_eq!(watch.columns("b").start, first, "{after}");
        assert_eq!(watch.entry("c").widths, other.widths, "{after}");
    }
    assert_eq!(watch.turn_at(at, &program), ["b rows"]);
}

/// Any order of moves, turns, steps, and pauses: the bar that stands out is the one that the next turn
/// moves, and a bar at the mouse that it moves stands out.
#[test]
fn what_stands_out_is_what_the_wheel_moves() {
    let programs = [beside(&[]), beside(&["e"]), beside(&["a", "e"])];
    let (mut bright, mut dark) = (0, 0);
    for seed in 0..12 {
        let mut random = Random(seed);
        let mut watch = Watch::with_variables(&programs[0]);
        (watch.last()).write(crate::debugger::Stream::Stdout, "7\n".repeat(2000));
        let mut program = &programs[0];
        let mut at = (0, 0);
        for step in 0..60 {
            let context = format!("seed {seed}, step {step}");
            let area = watch.values_area().unwrap();
            let detail = watch.info.detail_area;
            let any = |random: &mut Random| {
                let y = area.y + random.below(area.height.into()) as u16;
                let x = match random.below(6) {
                    0 => detail.x + 5,
                    1 | 2 => area.right() - 2,
                    3 => area.right(),
                    _ => area.x + random.below(area.width.into()) as u16,
                };
                (x, y)
            };
            watch.now += ms([5, 60, 130, 240, 260, 700][random.below(6) as usize]);
            watch.look();
            watch.stops(program);
            match random.below(8) {
                0 | 1 => {
                    at = any(&mut random);
                    watch.mouse(PointerKind::Move, at);
                    watch.stops(program);
                    continue;
                }
                2 => {
                    program = &programs[random.below(3) as usize];
                    watch.step(program);
                    continue;
                }
                3 => {
                    // To the side, which nobody can see before.
                    let mut event = pointer(PointerKind::ScrollDown, at.0, at.1);
                    event.modifiers.alt = true;
                    let before = Places::of(&watch);
                    watch.events([TerminalEvent::Pointer(event)]);
                    watch.stops(program);
                    let moved = before.moved_to(&Places::of(&watch));
                    if let (Some(bright), [moved]) = (watch.bright(), &moved[..]) {
                        assert_eq!(&bright, moved, "{context}");
                    }
                    // Once that is over, what stands out is for a turn up or down again.
                    watch.now += ms(300);
                    watch.look();
                    watch.stops(program);
                    continue;
                }
                4 => at = any(&mut random),
                _ => {}
            }
            // The mouse can also go there with the wheel. What stood out was at another place then.
            let is_there = watch.app.debug_values().is_mouse_at(at);
            let expected = watch.bright().filter(|_| is_there);
            let there = (watch.app.debug_values().bar_at(at)).filter(|_| is_there);
            let moved = watch.turn_at(at, program);
            assert!(moved.len() <= 1, "{context}: {moved:?}");
            if let Some(expected) = expected.clone() {
                bright += 1;
                assert!(
                    moved.is_empty() || moved == [expected],
                    "{context}: {moved:?}"
                );
            }
            if let (Some(there), [moved]) = (&there, &moved[..])
                && there == moved
            {
                assert_eq!(expected.as_ref(), Some(there), "{context}");
            }
            // What it moves now stands out if it is at the mouse, and nothing else does.
            let now = watch.bright();
            if let Some(now) = &now {
                assert!(
                    moved.is_empty() || moved == [now.clone()],
                    "{context}: {now}"
                );
            }
            let below = watch.app.debug_values().bar_at(at);
            if let (Some(below), [moved]) = (&below, &moved[..])
                && below == moved
            {
                assert_eq!(now.as_ref(), Some(below), "{context}");
            } else if below.is_some() {
                dark += 1;
            }
        }
    }
    assert!(bright > 40 && dark > 10, "{bright} {dark}");
}

// ---------------------------------------------------------------------------------------------
// What was agreed, and what no test noticed.

/// The array is too short for the column that the user wants. Its rows are moved up and down
/// meanwhile, and once it is long again it is at that column.
#[test]
fn a_column_comes_back_also_after_the_short_array_was_moved() {
    let of = |length: u64| Program::main([("n", number(length)), ("b", cells(300, length))]);
    for is_wheel in [true, false] {
        let mut watch = Watch::with_variables(&of(90));
        let edge = watch.entry("b").bar.len() as i32 / 2;
        watch.pull(Bar::Columns, "b", (edge, 0), &of(90));
        watch.now += GAP;
        watch.mouse_leaves();
        watch.stops(&of(90));
        let wanted = watch.columns("b");
        assert!(wanted.start > 20 && wanted.end < 90, "{wanted:?}");
        for length in [12, 90, 5, 90, 20, 90] {
            watch.step(&of(length));
            if length < 90 {
                assert!(watch.columns("b").start < wanted.start);
                let rows = watch.rows("b").start;
                if is_wheel {
                    let at = watch.thumb(Bar::Rows, "b");
                    watch.wheel(PointerKind::ScrollDown, at, &of(length));
                    watch.now += ms(600);
                    watch.look();
                    watch.stops(&of(length));
                } else {
                    watch.pull(Bar::Rows, "b", (0, 1), &of(length));
                }
                assert!(watch.rows("b").start > rows);
            } else {
                assert_eq!(watch.columns("b").start, wanted.start, "{is_wheel}");
            }
        }
    }
}

/// What the user wants to see is not there, and nothing more is on its way. That is told at once, and
/// not after the 0.2 seconds in which it could still come.
#[test]
fn what_will_not_come_says_so_at_once() {
    let program = with_rows(300, 300);
    for is_coming in [true, false] {
        let mut watch = Watch::with_variables(&program);
        let first = watch.last().views.borrow().len() as u64;
        let rail = watch.thumb(Bar::Rows, "b");
        for _ in 0..60 {
            watch.mouse(PointerKind::ScrollDown, rail);
        }
        watch.unanswered();
        watch.now += ms(5);
        watch.look();
        assert_eq!(watch.rows("b").start, 0);
        let is_loading = |watch: &mut Watch| {
            let lines = watch.variables();
            lines.iter().any(|line| line.contains("Loading…"))
        };
        assert!(!is_loading(&mut watch));
        watch.answers_to(first, &program);
        if !is_coming {
            watch.nothing_follows();
        }
        watch.now += ms(1);
        watch.look();
        assert_eq!(is_loading(&mut watch), !is_coming);
        watch.stops(&program);
        assert_eq!(watch.rows("b").start, 180);
    }
}
