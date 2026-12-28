//! The same with what begins at another end or has something else beside its name: bitsets, arrays of
//! characters, heaps, and stacks. And what is left of a place when a variable gets another type.

use super::*;
use crate::tui::debug_values::program::{
    BITS, HEAP, STACKED_COLUMNS, STACKED_ROWS, bitset, marked,
};

/// Digits without any pattern, so that a part of them is at one place only.
fn digits(count: usize, seed: u64) -> String {
    let mut random = Random(seed);
    (0..count)
        .map(|_| ['0', '1'][random.below(2) as usize])
        .collect()
}

/// The same for characters.
fn characters(count: usize, seed: u64) -> String {
    let mut random = Random(seed);
    let one = |_| char::from(b'!' + random.below(94) as u8);
    (0..count).map(one).collect()
}

fn bits_of(seed: u64) -> String {
    digits(1000, seed)
}

fn rows_of(name: &str) -> Vec<String> {
    let of: fn(usize, u64) -> String = if name == "v" { digits } else { characters };
    (0..100).map(|row| of(300, row + 7)).collect()
}

/// A bitset, an array of characters, and one with 100 rows of each.
fn dense() -> Program {
    Program::main([
        ("n", number(1)),
        ("bb", bitset(bits_of(1))),
        ("s", Whole::Line(characters(400, 2))),
        ("v", marked(BITS, Whole::Board(rows_of("v")))),
        ("t", Whole::Board(rows_of("t"))),
    ])
}

/// What is drawn of an array with one dimension is what its columns tell, with its range or without
/// it. Returns the columns.
#[track_caller]
fn assert_line(watch: &mut Watch, name: &str, all: &str) -> Range<u64> {
    let lines = watch.variables();
    let start = format!(" {name} = ");
    let line = lines
        .iter()
        .find_map(|line| Some(line.split_once(&start)?.1));
    let line = line.unwrap_or_else(|| panic!("no {name}: {lines:?}"));
    let shown = watch.columns(name);
    let total = all.len() as u64;
    let (from, to) = (shown.start, shown.end);
    let before = if from > 0 { "…" } else { "" };
    let after = if to < total { "…" } else { "" };
    let part = &all[from as usize..to as usize];
    let whole = format!("{before}{part}{after}");
    if line.starts_with("bits ") {
        // Over the first ones, and the last ones stay where they are.
        let range = format!("bits {}–{} / {total} …", total - 1 - from, total - to);
        let rest: String = whole.chars().skip(range.chars().count()).collect();
        assert_eq!(line, format!("{range}{rest}"), "{whole}");
    } else if let Some(line) = line.strip_suffix(&format!("  {from}–{} / {total}", to - 1)) {
        let line = line.trim_end().trim_end_matches('…');
        assert!(whole.starts_with(line) && line.len() > 9, "{line}\n{whole}");
    } else {
        assert_eq!(line, whole);
    }
    shown
}

/// The same for the rows of `v` and `t`. Those of `v` have the numbers of the bits.
#[track_caller]
fn assert_rows(watch: &mut Watch, name: &str) -> [Range<u64>; 2] {
    let all = rows_of(name);
    let lines = watch.variables();
    let entry = watch.entry(name);
    let [rows, columns] = [&entry.rows, &entry.columns].map(|part| part.shown.clone());
    let before = if columns.start > 0 { "…" } else { "" };
    let after = if columns.end < 300 { "…" } else { "" };
    for (line, row) in entry.rail.clone().zip(rows.clone()) {
        let part = &all[row as usize][columns.start as usize..columns.end as usize];
        let line = &lines[line];
        let there = line.trim_end_matches(['│', '┃', ' ']);
        assert!(
            there.ends_with(&format!(" {before}{part}{after}")),
            "{line}"
        );
        let index = line.split_whitespace().next().unwrap();
        assert_eq!(index, row.to_string());
    }
    if let Some((_, range)) = lines[entry.head.unwrap()].split_once("   ")
        && let Some((_, columns)) = range.rsplit_once("   ")
        && columns.contains(" / 300")
    {
        let shown = &entry.columns.shown;
        let expected = if name == "v" {
            format!("bits {}–{} / 300", 299 - shown.start, 300 - shown.end)
        } else {
            format!("cols {}–{} / 300", shown.start, shown.end - 1)
        };
        assert_eq!(columns, expected);
    }
    [rows, columns]
}

/// The keys belong to this array from now on.
#[track_caller]
fn select(watch: &mut Watch, name: &str, program: &Program) {
    watch.mouse_leaves();
    for key in ['['; 9].into_iter().chain([']'; 9]) {
        if watch.mark() == name {
            return;
        }
        watch.press_at(key, program);
    }
    panic!("no {name}");
}

#[track_caller]
fn assert_dense(watch: &mut Watch) {
    assert_line(watch, "bb", &bits_of(1));
    assert_line(watch, "s", &characters(400, 2));
    assert_rows(watch, "v");
    assert_rows(watch, "t");
}

/// How many elements each of them has in a row.
const DENSE: [(&str, u64); 4] = [("bb", 1000), ("s", 400), ("v", 300), ("t", 300)];

fn is_of_bits(name: &str) -> bool {
    matches!(name, "bb" | "v")
}

// ---------------------------------------------------------------------------------------------
// Every way to move them.

/// A bitset begins with its bit 0, and what the keys do is what they do with every other array. The
/// place at its left end is one that the user chose, so it stays over the next stops.
#[test]
fn the_keys_move_a_bitset_from_its_right_end() {
    let program = dense();
    let mut watch = Watch::with_variables(&program);
    for (name, total) in DENSE {
        select(&mut watch, name, &program);
        let first = watch.columns(name);
        let (back, on) = if is_of_bits(name) {
            assert_eq!(first.end, total, "{name}");
            ('H', 'L')
        } else {
            assert_eq!(first.start, 0, "{name}");
            ('L', 'H')
        };
        assert!(!watch.press(char(on)), "{name} is at its start");
        // To the other end, where each press shows something else.
        let mut last = first.clone();
        while watch.press(char(back)) {
            watch.stops(&program);
            watch.now += ms(30);
            assert_dense(&mut watch);
            let now = watch.columns(name);
            assert_ne!(now, last);
            last = now;
        }
        let is_at_the_end = |shown: &Range<u64>| {
            if back == 'H' {
                shown.start == 0
            } else {
                shown.end == total
            }
        };
        assert!(is_at_the_end(&last), "{name}: {last:?}");
        for _ in 0..3 {
            watch.step(&program);
            assert_eq!(watch.columns(name), last, "{name}");
        }
        // Also with less room, where every array begins with the element that was the first one, and
        // with as much as before.
        let width = watch.size.0;
        for less in [20, 11, 0] {
            watch.size.0 = width - less;
            watch.stops(&program);
            assert_dense(&mut watch);
            assert_eq!(watch.columns(name).start, last.start, "{name}");
        }
        assert_eq!(watch.columns(name), last, "{name}");

        // Back again: there it is as if nobody had moved it.
        while watch.press(char(on)) {
            watch.stops(&program);
            watch.now += ms(30);
            assert_dense(&mut watch);
        }
        assert_eq!(watch.columns(name), first, "{name}");
        for less in [7, 20, 0] {
            watch.size.0 = width - less;
            watch.stops(&program);
            let shown = watch.columns(name);
            let is_there = if is_of_bits(name) {
                shown.end == total
            } else {
                shown.start == 0
            };
            assert!(is_there, "{name} with {less} less: {shown:?}");
            assert_dense(&mut watch);
        }
    }
}

/// With the bar and with the wheel, and while something is held as well.
#[test]
fn the_mouse_moves_them_to_both_ends() {
    let program = dense();
    for (name, total) in DENSE {
        let mut watch = Watch::with_variables(&program);
        select(&mut watch, name, &program);
        let start = watch.chosen();
        let first = watch.columns(name);
        let is_bits = is_of_bits(name);
        let bar = if matches!(name, "bb" | "s") {
            Bar::Values
        } else {
            Bar::Columns
        };
        let area = watch.values_area().unwrap();
        let y = area.y + watch.entry(name).head.unwrap() as u16;
        let (left, right) = ((0, y), (area.right() + 30, y));
        let (there, back) = if is_bits {
            (left, right)
        } else {
            (right, left)
        };
        let is_at = |shown: &Range<u64>, (x, _): (u16, u16)| {
            if x == 0 {
                shown.start == 0
            } else {
                shown.end == total
            }
        };
        assert!(is_at(&first, back), "{name}: {first:?}");

        let from = if bar == Bar::Values && is_bits {
            // The thumb is at the right end.
            let from = (area.x + watch.entry(name).bar.end as u16 - 2, y);
            assert!(watch.mouse(PointerKind::Down(LEFT), from));
            from
        } else {
            watch.take(bar, name)
        };
        let mut last = first.clone();
        for step in 1..=12 {
            let x = i32::from(from.0) + (i32::from(there.0) - i32::from(from.0)) * step / 12;
            watch.drag_to((x as u16, y), &program);
            assert_dense(&mut watch);
            let line = watch.variables()[usize::from(y - area.y)].clone();
            let word = if is_bits { "bits " } else { "–" };
            assert!(line.contains(word), "it tells where it is: {line}");
            let now = watch.columns(name);
            let is_on = if is_bits {
                now.start <= last.start
            } else {
                now.start >= last.start
            };
            assert!(is_on, "{name}: {now:?} after {last:?}");
            last = now;
        }
        assert!(is_at(&last, there), "{name}: {last:?}");
        // Back to where it was taken, and to the other end once more.
        watch.drag_to(from, &program);
        assert_eq!(watch.columns(name), first, "{name}");
        watch.drag_to(there, &program);
        watch.let_go(there, &program);
        assert!(is_at(&watch.columns(name), there), "{name}");
        watch.step(&program);
        assert!(is_at(&watch.columns(name), there), "{name}");
        assert_ne!(watch.chosen(), start);

        // The wheel goes back, a few elements at a time, until nothing is left to do.
        watch.now += GAP;
        watch.mouse_leaves();
        let bar = (area.x + watch.entry(name).bar.start as u16 + 1, y);
        let kind = if is_bits {
            PointerKind::ScrollRight
        } else {
            PointerKind::ScrollLeft
        };
        let mut notches = 0;
        while !is_at(&watch.columns(name), back) {
            watch.now += ms(20);
            watch.wheel(kind, bar, &program);
            assert_dense(&mut watch);
            notches += 1;
            assert!(notches < 1000, "{name} stands still");
        }
        assert_eq!(watch.columns(name), first, "{name}");
        watch.now += GAP;
        watch.mouse_leaves();
        watch.stops(&program);
        assert_eq!(watch.chosen(), start, "{name}: as if nothing had been done");
    }
}

/// The heights, and what is folded, have nothing to do with the end at which a bitset begins.
#[test]
fn a_bitset_is_folded_and_gets_higher_like_any_other_array() {
    let program = dense();
    let mut watch = Watch::with_variables(&program);
    for name in ["v", "t"] {
        let columns = watch.columns(name);
        watch.pull(Bar::Edge, name, (0, 4), &program);
        assert_eq!(assert_rows(&mut watch, name), [0..9, columns.clone()]);
        watch.pull(Bar::Rows, name, (0, 3), &program);
        let [rows, now] = assert_rows(&mut watch, name);
        assert!(rows.start > 0 && now == columns, "{name}");
        watch.reset(name, &program);
        assert_eq!(watch.entry(name).height, 5);
    }
    let area = watch.values_area().unwrap();
    for (name, size) in [("bb", "1000"), ("s", "400"), ("v", "100 × 300")] {
        // A click on the name does that as well, and then nothing tells where it is any more.
        select(&mut watch, name, &program);
        watch.now += ms(1000);
        watch.stops(&program);
        let before = watch.variables();
        let y = area.y + watch.entry(name).head.unwrap() as u16;
        for is_folded in [true, false] {
            watch.mouse(PointerKind::Down(LEFT), (area.x + 2, y));
            watch.let_go((area.x + 2, y), &program);
            watch.mouse_leaves();
            watch.now += GAP;
            watch.stops(&program);
            if is_folded {
                let line = &watch.variables()[usize::from(y - area.y)];
                assert_eq!(*line, format!("▶ {name}  {size}"));
            }
        }
        assert_eq!(watch.variables(), before);
    }
}

/// `heap` belongs to the name: nothing that comes with the mouse is over it.
#[test]
fn heap_is_always_there() {
    let program = Program::main([
        ("pq", marked(HEAP, line(200))),
        ("h", marked(HEAP, cells(100, 100))),
    ]);
    let mut watch = Watch::with_variables(&program);
    watch.pull(Bar::Edge, "h", (0, 3), &program);
    let area = watch.values_area().unwrap();
    let mut seen = 0;
    for name in ["pq", "h"] {
        let y = area.y + watch.entry(name).head.unwrap() as u16;
        for x in area.x..area.right() {
            for kind in [PointerKind::Move, PointerKind::ScrollUp] {
                watch.mouse(kind, (x, y));
                watch.stops(&program);
                let line = watch.variables()[usize::from(y - area.y)].clone();
                let start = if name == "h" { "h heap" } else { "pq = heap {" };
                let behind = line.trim_start_matches(['▼', ' ']);
                assert!(behind.starts_with(start), "{line}");
                seen += usize::from(line.contains(['↕', '↥', '━', '─']));
            }
        }
    }
    assert!(seen > 0);
    // Folded, only its size counts.
    let y = area.y + watch.entry("pq").head.unwrap() as u16;
    watch.now += GAP;
    watch.mouse(PointerKind::Down(LEFT), (area.x + 2, y));
    watch.let_go((area.x + 2, y), &program);
    watch.mouse_leaves();
    assert_eq!(watch.variables()[usize::from(y - area.y)], "▶ pq  200");
}

/// Nothing is drawn beside its place, wherever the mouse is and whatever it holds.
#[test]
fn no_screen_is_too_small_for_them() {
    let program = Program::main([
        ("bb", bitset(bits_of(1))),
        ("s", Whole::Line(characters(400, 2))),
        ("pq", marked(HEAP, line(50))),
        ("v", marked(BITS, Whole::Board(rows_of("v")))),
        ("h", marked(HEAP, cells(40, 40))),
    ]);
    let mut watch = Watch::with_variables(&program);
    watch.size = (78, 30);
    watch.draw();
    watch.press(char('V'));
    let mut random = Random(9);
    for width in (4..70).step_by(5) {
        for height in [6, 9, 23] {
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
                    (PointerKind::ScrollLeft, to),
                ] {
                    watch.now += ms(100);
                    watch.mouse(kind, at);
                    watch.draw();
                    watch.stops(&program);
                    if watch.app.debug_values().last_drawn().is_some() {
                        assert_nothing_is_late(&mut watch);
                    }
                }
            }
        }
    }
}

/// The line between the details and the variables moves, and the bit 0 stays at the edge.
#[test]
fn the_right_end_stays_while_the_area_gets_wider_and_narrower() {
    let program = dense();
    let mut watch = Watch::with_variables(&program);
    for is_moved in [false, true] {
        if is_moved {
            // To the left and back again.
            for (name, _) in DENSE.iter().filter(|(name, _)| is_of_bits(name)) {
                select(&mut watch, name, &program);
                watch.press_at('H', &program);
                while watch.press(char('L')) {
                    watch.stops(&program);
                }
            }
        }
        let y = watch.values_area().unwrap().y + 9;
        let x = |watch: &Watch| watch.values_area().unwrap().x - 1;
        let from = x(&watch);
        watch.mouse(PointerKind::Down(LEFT), (from, y));
        for to in [from + 5, from + 11, from - 8, from + 13, from] {
            watch.mouse(PointerKind::Drag(LEFT), (to, y));
            watch.stops(&program);
            assert_eq!(x(&watch), to);
            assert_dense(&mut watch);
            assert_eq!(watch.columns("bb").end, 1000);
            assert_eq!(watch.columns("v").end, 300);
            assert_eq!(watch.columns("s").start, 0);
        }
        watch.mouse(PointerKind::Up(LEFT), (from, y));
        watch.stops(&program);
        assert_eq!(watch.columns("bb").end, 1000);
    }
}

// ---------------------------------------------------------------------------------------------
// Another type.

#[track_caller]
fn assert_nothing_is_late(watch: &mut Watch) {
    let lines = watch.variables();
    assert!(
        !lines.iter().any(|line| line.contains("Loading…")),
        "{lines:?}"
    );
}

/// The program is debugged anew, as after a change of its source.
fn debug_again(watch: &mut Watch, program: &Program) {
    watch.press(KeyCode::Escape);
    watch.ended();
    watch.write("D.cpp", BUILT);
    watch.select(D, "D.cpp", 2);
    watch.press(char('D'));
    watch.turn();
    watch.runs();
    watch.stops(program);
}

fn stacked_rows(value: Whole) -> Whole {
    marked(STACKED_ROWS, value)
}

fn stacked(value: Whole) -> Whole {
    marked(STACKED_COLUMNS, value)
}

/// The elements of an array lie in another direction now: what the user chose for the old one means
/// nothing for this one, and it begins from the start. Where the direction is the same it stays, for
/// the rows and for the columns on their own.
#[test]
fn a_place_counts_only_for_the_direction_in_which_it_was_chosen() {
    let grid = || cells(100, 100);
    let board = || Whole::Board(rows_of("t"));
    let bits = || marked(BITS, Whole::Board(rows_of("v")));
    let whole_bits = || bitset(bits_of(1));
    let text = || Whole::Line(characters(1000, 2));
    // Which places stay: that of the rows, and that of the columns.
    let one = |from: Whole, to: Whole, stays: bool| (from, to, [None, Some(stays)]);
    let two =
        |from: Whole, to: Whole, rows: bool, columns: bool| (from, to, [Some(rows), Some(columns)]);
    let changes = [
        // A vector becomes a deque, and an array of characters.
        one(line(1000), line(999), true),
        one(line(1000), text(), true),
        one(line(1000), marked(HEAP, line(1000)), true),
        one(line(1000), stacked(line(1000)), false),
        one(line(1000), whole_bits(), false),
        one(text(), whole_bits(), false),
        one(stacked(line(1000)), whole_bits(), false),
        one(whole_bits(), whole_bits(), true),
        two(grid(), grid(), true, true),
        two(grid(), board(), true, true),
        two(grid(), bits(), true, false),
        two(board(), bits(), true, false),
        two(grid(), stacked_rows(grid()), false, true),
        two(grid(), stacked(grid()), true, false),
        two(stacked_rows(grid()), stacked(grid()), false, false),
        two(stacked_rows(grid()), bits(), false, false),
        // Another number of dimensions.
        (line(1000), grid(), [None, Some(true)]),
        (line(1000), bits(), [None, Some(false)]),
    ];
    let with = |a: &Whole| Program::main([("n", number(1)), ("a", a.clone()), ("z", line(200))]);
    for (at, (one, other, stay)) in changes.into_iter().enumerate() {
        for (from, to) in [(&one, &other), (&other, &one)] {
            for is_new_session in [false, true] {
                let (from, to) = (with(from), with(to));
                let context = format!("change {at} {is_new_session}");
                let mut watch = Watch::with_variables(&from);
                let start = [watch.rows("a"), watch.columns("a")];
                watch.pull(Bar::Values, "z", (20, 0), &from);
                let z = watch.columns("z");
                assert!(z.start > 0);
                select(&mut watch, "a", &from);
                // Away from where it begins.
                let is_bits = watch.entry("a").is_bits;
                watch.now += GAP;
                watch.undrawn([char(if is_bits { 'H' } else { 'L' }); 5]);
                let has_rows = watch.press(char('J'));
                watch.undrawn([char('J'); 5]);
                watch.now += GAP;
                watch.stops(&from);
                let moved = [watch.rows("a"), watch.columns("a")];
                assert_ne!(moved[1], start[1], "{context}");
                assert_eq!(moved[0] != start[0], has_rows, "{context}");
                let height = watch.entry("a").height;

                if is_new_session {
                    debug_again(&mut watch, &to);
                } else {
                    watch.step(&to);
                }
                assert_nothing_is_late(&mut watch);
                // As if it had always been there.
                let mut other = Watch::with_variables(&to);
                let begin = [other.rows("a"), other.columns("a")];
                let now = [watch.rows("a"), watch.columns("a")];
                for ((stays, now), (begin, moved)) in
                    stay.into_iter().zip(&now).zip(begin.iter().zip(&moved))
                {
                    if stays == Some(true) {
                        assert_eq!(now.start, moved.start, "{context}");
                    } else {
                        assert_eq!(now, begin, "{context}");
                    }
                }
                assert_eq!(watch.columns("z"), z, "{context}");
                if has_rows && stay[0].is_some() {
                    assert_eq!(watch.entry("a").height, height);
                }
                // It is really there: the same as what somebody sees who goes there by hand.
                let lines = other.variables();
                if stay.iter().all(|stays| *stays != Some(true)) {
                    watch.now += GAP;
                    let is_of_a = |line: &&String| !line.starts_with("  z = ");
                    let of_a = |lines: &[String]| {
                        let cut = |line: &String| {
                            // The range of what is selected.
                            line.split("   ").next().unwrap().to_owned()
                        };
                        lines.iter().filter(is_of_a).map(cut).collect::<Vec<_>>()
                    };
                    assert_eq!(of_a(&watch.variables()), of_a(&lines), "{context}");
                }

                // What was reset does not come back with the old type.
                watch.step(&from);
                assert_nothing_is_late(&mut watch);
                let again = [watch.rows("a"), watch.columns("a")];
                for ((stays, now), (start, moved)) in
                    stay.into_iter().zip(&again).zip(start.iter().zip(&moved))
                {
                    if stays == Some(false) {
                        assert_eq!(now, start, "{context}");
                    } else {
                        assert_eq!(now.start, moved.start, "{context}");
                    }
                }
            }
        }
    }
}

/// `vector<int> a(1000)` from its element 500 on, `bitset<1000>` in its place, and back: nothing waits
/// for a place that nobody wants any more, also if GDB takes its time.
#[test]
fn a_bitset_in_the_place_of_a_vector_shows_its_bit_0() {
    let vector = Program::main([("a", line(1000))]);
    let bits = Program::main([("a", bitset(bits_of(1)))]);
    let rows = Program::main([("a", marked(BITS, Whole::Board(rows_of("v"))))]);
    for (from, to, total) in [(&vector, &bits, 1000), (&vector, &rows, 300)] {
        let mut watch = Watch::with_variables(from);
        while watch.columns("a").start < 500 {
            watch.press_at('L', from);
            watch.now += ms(30);
        }
        let place = watch.columns("a");
        assert!((500..520).contains(&place.start));
        // The first answer is still for that place.
        watch.goes_on();
        watch.now += ms(30);
        let asked = watch.view().parts[&variable("main", "a")];
        assert!(asked.column.is_some());
        watch.answers(to);
        watch.unanswered();
        // If that has nothing of the beginning it is asked for now, without a word of where that is,
        // and what was there stays meanwhile.
        assert_nothing_is_late(&mut watch);
        assert_eq!(watch.view().parts.is_empty(), total == 1000);
        watch.stops(to);
        assert_eq!(watch.columns("a").end, total);
        assert_nothing_is_late(&mut watch);

        // Far into the bits, and then the vector is there again.
        watch.now += GAP;
        watch.undrawn([char('H'); 9]);
        watch.stops(to);
        assert!(watch.columns("a").end < total);
        watch.step(from);
        assert_eq!(watch.columns("a").start, 0);
        assert_nothing_is_late(&mut watch);
    }

    // Whoever held the array keeps nothing in the hand.
    let mut watch = Watch::with_variables(&vector);
    let (x, y) = watch.take(Bar::Values, "a");
    watch.drag_to((x + 10, y), &vector);
    assert!(watch.columns("a").start > 0);
    watch.step(&bits);
    watch.mouse(PointerKind::Drag(LEFT), (x + 12, y));
    watch.stops(&bits);
    assert_nothing_is_late(&mut watch);
    watch.let_go((x + 12, y), &bits);
    watch.step(&bits);
    assert_line(&mut watch, "a", &bits_of(1));
}

/// Nobody can tell the direction of what cannot be read, and what is not there has none: that is not
/// another one.
#[test]
fn what_is_missing_for_a_moment_keeps_its_place() {
    let with = |a: Option<Whole>| {
        let a = a.map(|a| ("a", a));
        Program::main([("n", number(1))].into_iter().chain(a))
    };
    let text = Whole::One(crate::debugger::Kind::Text, "\"abc\"".into());
    let away = [
        Some(Whole::Unsupported),
        Some(Whole::Unreadable),
        // It is never read: there is too much before it.
        Some(Whole::Narrow(0, Box::new(bitset(bits_of(3))))),
        Some(text),
        Some(number(7)),
        None,
    ];
    for array in [
        line(1000),
        stacked(line(1000)),
        bitset(bits_of(1)),
        marked(BITS, Whole::Board(rows_of("v"))),
        stacked_rows(cells(100, 100)),
    ] {
        let there = with(Some(array));
        let mut watch = Watch::with_variables(&there);
        let key = if watch.entry("a").is_bits { 'H' } else { 'L' };
        watch.press_at(key, &there);
        watch.press_at(key, &there);
        watch.press_at('J', &there);
        let place = [watch.rows("a"), watch.columns("a")];
        for value in &away {
            let gone = with(value.clone());
            watch.step(&gone);
            let lines = watch.variables();
            match value {
                Some(Whole::One(_, text)) => {
                    assert!(
                        lines
                            .iter()
                            .any(|line| line.ends_with(&format!("a = {text}")))
                    );
                }
                Some(_) => assert!(lines.iter().any(|line| line.contains("a ("))),
                None => assert_eq!(lines.len(), 2, "{lines:?}"),
            }
            watch.step(&there);
            assert_eq!([watch.rows("a"), watch.columns("a")], place, "{value:?}");
            assert_nothing_is_late(&mut watch);
        }
    }
}
