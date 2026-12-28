//! An array that can be read where it begins, but not where the user went to: the way there takes GDB
//! too long. The user can go back, and only the user does.

use super::*;
use crate::tui::debug_values::program::bitset;

/// `b` is one of several arrays.
fn beside(b: Whole) -> Program {
    Program::main([
        ("n", number(0)),
        ("a", line(200)),
        ("b", b),
        ("c", cells(100, 100)),
        ("d", cells(10, 100)),
    ])
}

fn whole() -> Whole {
    cells(300, 100)
}

/// It is not read behind row 20.
fn far() -> Whole {
    Whole::Far(20, Box::new(whole()))
}

fn never() -> Whole {
    Whole::Narrow(0, Box::new(whole()))
}

fn select(watch: &mut Watch, name: &str, program: &Program) {
    for _ in 0..6 {
        if watch.mark() == name {
            return;
        }
        watch.press_at(']', program);
    }
    for _ in 0..6 {
        if watch.mark() == name {
            return;
        }
        watch.press_at('[', program);
    }
    panic!("{name} is not there: {:?}", watch.variables());
}

fn click_name(watch: &mut Watch, name: &str, program: &Program) {
    watch.now += GAP;
    let (area, entry) = (watch.values_area().unwrap(), watch.entry(name));
    let at = (area.x + 2, area.y + entry.head.unwrap() as u16);
    assert!(watch.mouse(PointerKind::Down(LEFT), at));
    watch.stops(program);
    watch.let_go(at, program);
    watch.mouse_leaves();
}

/// The cell behind the name of an array, on the line that says why it is not there.
fn at_reason(watch: &mut Watch, name: &str) -> (u16, u16) {
    let area = watch.values_area().unwrap();
    let lines = watch.variables();
    // With the mark that folds it if the mouse is there.
    let is_it =
        |line: &String| line.strip_prefix(['▼', ' ']) == Some(&format!(" {name} (limit exceeded)"));
    let line = lines.iter().position(is_it);
    let line = line.unwrap_or_else(|| panic!("{name} is there: {lines:?}"));
    (area.x + 8, area.y + line as u16)
}

fn scroll(watch: &Watch) -> usize {
    watch.app.debug_values().last_drawn().unwrap().scroll()
}

fn asked(watch: &Watch) -> usize {
    watch.last().views.borrow().len()
}

/// How high `b` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum High {
    First,
    Set,
    /// The place in it is that of the page.
    All,
}

const HIGH: [High; 3] = [High::First, High::Set, High::All];

/// Every array is somewhere else than in the beginning, one is folded, and `b` is farther away than
/// row 20. The mouse is nowhere.
fn away(program: &Program, high: High) -> Watch {
    let mut watch = Watch::with_variables(program);
    for (name, keys) in [("a", "LLL"), ("c", "JJJJLL"), ("b", "LL")] {
        select(&mut watch, name, program);
        for key in keys.chars() {
            watch.press_at(key, program);
        }
    }
    click_name(&mut watch, "d", program);
    select(&mut watch, "b", program);
    match high {
        High::First => {}
        High::Set => watch.pull(Bar::Edge, "b", (0, 4), program),
        High::All => watch.expand("b", program),
    }
    watch.now += GAP;
    let area = watch.values_area().unwrap();
    if high == High::All {
        let at = (area.x + 9, area.bottom() - 3);
        for _ in 0..30 {
            watch.wheel(PointerKind::ScrollDown, at, program);
        }
    } else {
        watch.undrawn([char('J'); 30]);
        watch.stops(program);
    }
    watch.now += GAP;
    watch.mouse_leaves();
    watch.stops(program);
    watch
}

/// Where all arrays but `b` are, whether they are on the screen or not.
fn others(watch: &mut Watch, program: &Program) -> Vec<(Range<u64>, Range<u64>)> {
    // A name also has the colour while the mouse is there.
    watch.mouse_leaves();
    let parts = ["a", "c"].map(|name| {
        select(watch, name, program);
        (watch.rows(name), watch.columns(name))
    });
    select(watch, "d", program);
    assert!(watch.entry("d").is_folded);
    select(watch, "b", program);
    parts.into()
}

/// What the user can do to see `b` again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    Key,
    Wheel,
    Fold,
}

const BACK: [Back; 3] = [Back::Key, Back::Wheel, Back::Fold];

fn go_back(watch: &mut Watch, back: Back, program: &Program) {
    match back {
        Back::Key => watch.press_at('K', program),
        Back::Wheel => {
            let at = at_reason(watch, "b");
            watch.wheel(PointerKind::ScrollUp, at, program);
        }
        Back::Fold => {
            click_name(watch, "b", program);
            assert!(watch.entry("b").is_folded);
            click_name(watch, "b", program);
        }
    }
}

/// The values are read again and shown from the first one on, and nothing else is anywhere else.
#[test]
fn an_array_that_is_too_far_away_comes_back_from_its_beginning() {
    for (high, back) in HIGH
        .into_iter()
        .flat_map(|high| BACK.map(|back| (high, back)))
    {
        let context = format!("{high:?} {back:?}");
        let there = &mut away(&beside(whole()), high);
        assert!(there.rows("b").start > 20, "{context}");
        let height = there.entry("b").height;
        let kept = others(there, &beside(whole()));

        let program = beside(far());
        let mut watch = away(&program, high);
        at_reason(&mut watch, "b");
        let (before, line) = (asked(&watch), scroll(&watch));
        go_back(&mut watch, back, &program);
        // One question for each thing that the user did. If all of its rows are there again, one more
        // for those below the screen, unless their number is known because it was folded.
        let questions = 1 + usize::from(back == Back::Fold || high == High::All);
        assert_eq!(asked(&watch) - before, questions, "{context}");
        let entry = watch.entry("b");
        assert_eq!((entry.rows.shown.start, entry.columns.shown.start), (0, 0));
        assert_eq!((entry.height, entry.is_folded), (height, false));
        // The page stays. If the top of the screen was in the array, its name is there now.
        if high == High::All {
            assert_eq!(entry.head, Some(0), "{context}");
        } else {
            assert_eq!(scroll(&watch), line, "{context}");
            assert!(entry.head.is_some(), "{context}");
        }
        let lines = watch.variables();
        assert!(!lines.iter().any(|line| line.contains("Loading")));
        assert_one_moment(&mut watch);
        // It goes on from there as ever, also at the next stop.
        watch.step(&program);
        assert_eq!(watch.rows("b").start, 0, "{context}");
        watch.press_at('J', &program);
        let start = watch.rows("b").start;
        assert!((1..=20).contains(&start), "{context}: {start}");
        assert_eq!(others(&mut watch, &program), kept, "{context}");
    }
}

/// The wheel that moved the rows of an array until it was too far away turns back.
#[test]
fn the_wheel_on_a_rail_turns_back() {
    let program = beside(far());
    let mut watch = Watch::with_variables(&program);
    let at = watch.thumb(Bar::Rows, "b");
    for _ in 0..12 {
        watch.now += ms(50);
        watch.wheel(PointerKind::ScrollDown, at, &program);
    }
    at_reason(&mut watch, "b");
    for _ in 0..4 {
        watch.now += ms(50);
        watch.wheel(PointerKind::ScrollUp, at, &program);
        assert_eq!((watch.rows("b"), scroll(&watch)), (0..5, 0));
    }
    watch.wheel(PointerKind::ScrollDown, at, &program);
    assert_eq!(watch.rows("b"), 3..8);
}

/// The same if the page moves through its rows, and the mouse is where it was all the time. Then the
/// page goes on to what is above.
#[test]
fn the_wheel_of_the_page_turns_back() {
    let program = beside(far());
    let mut watch = Watch::with_variables(&program);
    watch.expand("b", &program);
    watch.now += GAP;
    let area = watch.values_area().unwrap();
    let at = (area.x + 9, area.bottom() - 3);
    for pause in [ms(50), GAP] {
        for _ in 0..30 {
            watch.now += ms(50);
            watch.wheel(PointerKind::ScrollDown, at, &program);
        }
        assert_eq!(at_reason(&mut watch, "b").1, area.y);
        watch.now += pause;
        watch.wheel(PointerKind::ScrollUp, at, &program);
        let entry = watch.entry("b");
        assert_eq!((entry.head, entry.rows.shown.start), (Some(0), 0));
        let line = scroll(&watch);
        watch.now += ms(50);
        watch.wheel(PointerKind::ScrollUp, at, &program);
        assert_eq!(scroll(&watch), line - 3);
        assert_eq!(watch.entry("b").head, Some(3));
    }
}

/// It is at its beginning, but was asked for from far away: its last rows were above the next array.
#[test]
fn what_was_asked_for_can_be_too_far_away_too() {
    let program = beside(far());
    for back in BACK {
        let mut watch = Watch::with_variables(&program);
        watch.expand("b", &program);
        watch.mouse_leaves();
        select(&mut watch, "c", &program);
        select(&mut watch, "a", &program);
        select(&mut watch, "c", &program);
        select(&mut watch, "b", &program);
        at_reason(&mut watch, "b");
        go_back(&mut watch, back, &program);
        let rows = watch.rows("b");
        assert!(rows.start == 0 && rows.end > 10, "{back:?}: {rows:?}");
    }
}

/// The top of the screen is right behind its rows. Its name is there once it is back.
#[test]
fn an_array_that_ends_above_the_screen_comes_back_with_its_name() {
    let mut watch = away(&beside(whole()), High::First);
    watch.size.1 = 15;
    watch.stops(&beside(whole()));
    let at = (
        watch.values_area().unwrap().x + 9,
        watch.values_area().unwrap().y + 1,
    );
    for _ in 0..4 {
        watch.wheel(PointerKind::ScrollDown, at, &beside(whole()));
    }
    watch.mouse_leaves();
    let lines = watch.variables();
    assert!(
        lines[0].is_empty() && lines[1].starts_with("  c"),
        "{lines:?}"
    );
    let program = beside(far());
    watch.step(&program);
    go_back(&mut watch, Back::Key, &program);
    assert_eq!((watch.entry("b").head, watch.rows("b")), (Some(0), 0..5));
}

/// One that does not fit where it begins either is asked for there once, and not again.
#[test]
fn an_array_that_never_fits_is_not_asked_for_again() {
    for (high, back) in HIGH
        .into_iter()
        .flat_map(|high| BACK.map(|back| (high, back)))
    {
        let context = format!("{high:?} {back:?}");
        let program = beside(never());
        let mut watch = away(&beside(whole()), high);
        watch.step(&program);
        let before = asked(&watch);
        go_back(&mut watch, back, &program);
        at_reason(&mut watch, "b");
        let questions = if back == Back::Fold { 2 } else { 1 };
        assert_eq!(asked(&watch) - before, questions, "{context}");

        // Neither by itself, nor for a user who tries it again.
        let before = asked(&watch);
        for _ in 0..4 {
            watch.step(&program);
            watch.now += GAP;
            watch.look();
            assert!(!watch.press(char('K')), "{context}");
            watch.stops(&program);
        }
        assert_eq!(asked(&watch), before, "{context}");
        // The wheel turns the page there, as over everything else.
        let line = scroll(&watch);
        let at = at_reason(&mut watch, "b");
        watch.wheel(PointerKind::ScrollUp, at, &program);
        assert_eq!(scroll(&watch), line.saturating_sub(3), "{context}");
    }
}

/// Who does nothing sees the array where it was once it fits again.
#[test]
fn an_array_that_fits_again_is_where_it_was() {
    let (program, late) = (beside(whole()), beside(never()));
    for high in HIGH {
        let mut watch = away(&program, high);
        let (rows, columns) = (watch.rows("b"), watch.columns("b"));
        assert!(rows.start > 20 && columns.start > 0);
        let (before, lines) = (asked(&watch), watch.variables());
        for _ in 0..3 {
            for _ in 0..2 {
                watch.step(&late);
                at_reason(&mut watch, "b");
            }
            // The mouse over it is no operation, and neither is the way down, where nothing is.
            let at = at_reason(&mut watch, "b");
            watch.mouse(PointerKind::Move, at);
            watch.press_at('J', &late);
            watch.press_at('H', &late);
            watch.mouse_leaves();
            watch.step(&program);
            assert_eq!(watch.variables(), lines, "{high:?}");
        }
        assert_eq!((watch.rows("b"), watch.columns("b")), (rows, columns));
        // Other arrays can be on the screen meanwhile, and nothing is asked for in turns.
        assert!(asked(&watch) - before <= 1, "{high:?}");
    }
}

/// Only a wheel that begins to turn up there is for the array. It moves the page before and after.
#[test]
fn the_wheel_moves_the_page_beside_that() {
    let program = beside(far());
    let mut watch = away(&program, High::First);
    // The page is a little higher than the screen.
    watch.size.1 = 14;
    watch.stops(&program);
    let at = at_reason(&mut watch, "b");
    let first = scroll(&watch);
    let turn = |watch: &mut Watch, kind, pause| {
        watch.now += pause;
        watch.wheel(kind, at, &program);
        scroll(watch)
    };
    let (up, down) = (PointerKind::ScrollUp, PointerKind::ScrollDown);
    // Down, and then up again with the same turn, which passes over the array.
    assert_eq!(turn(&mut watch, down, GAP), first + 3);
    assert_eq!(turn(&mut watch, up, ms(50)), first);
    at_reason(&mut watch, "b");

    watch.now += GAP;
    watch.mouse_leaves();
    watch.look();
    for pause in [GAP, ms(50), ms(50), ms(50)] {
        // Many reports of one turn are one way back.
        assert_eq!(turn(&mut watch, up, pause), first);
        assert_eq!(watch.rows("b").start, 0);
        assert!(!watch.rows("b").is_empty());
    }
    assert_eq!(turn(&mut watch, down, ms(50)), first);
    // The next one is for the page, although the mouse is where it was.
    assert_eq!(turn(&mut watch, down, GAP), first + 3);
    assert_eq!(watch.rows("b").start, 0);
}

/// An array with one dimension, at the end where it begins.
#[test]
fn a_line_that_is_too_far_away_comes_back() {
    let digits: String = (0..1000)
        .map(|at| if at % 3 == 0 { '1' } else { '0' })
        .collect();
    for (value, key, is_bits) in [(line(200), 'L', false), (bitset(digits), 'H', true)] {
        let program = beside(Whole::Far(20, Box::new(value)));
        for back in BACK {
            let mut watch = Watch::with_variables(&program);
            select(&mut watch, "b", &program);
            let begins = watch.variables();
            watch.now += GAP;
            watch.undrawn([char(key); 12]);
            watch.stops(&program);
            at_reason(&mut watch, "b");
            go_back(&mut watch, back, &program);
            let columns = watch.entry("b").columns;
            assert_eq!(columns.shown.end == columns.total, is_bits, "{back:?}");
            assert_eq!(columns.shown.start == 0, !is_bits, "{back:?}");
            watch.now += ms(2000);
            watch.mouse_leaves();
            watch.look();
            assert_eq!(watch.variables(), begins, "{back:?}");
        }
    }
}
