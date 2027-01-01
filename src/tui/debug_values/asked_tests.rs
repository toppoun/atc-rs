use super::super::page::{ArrayState, Column};
use super::super::program::{BITS, HEAP, Program, Whole, bitset, key, marked, row, table};
use super::*;

/// Nothing moves.
static STEADY: Steady = Steady::new();

fn grid(rows: u64, columns: u64) -> Whole {
    table((0..rows).map(|row| vec![row; columns as usize]))
}

const NAMES: [&str; 26] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z",
];

fn wanted<'a>(values: Option<&'a Values>, state: &'a State, room: Room) -> Wanted<'a> {
    Wanted {
        values,
        state,
        room,
        steady: &STEADY,
        size: ViewSize::of_area(room.width as u16),
    }
}

/// How often GDB is asked while the page is scrolled from its start to its end, `lines` at a time,
/// and the margins of all of these questions. Nothing else is asked for while nobody does anything.
fn scrolled(program: &Program, room: Room, lines: usize) -> (usize, Vec<usize>) {
    let mut state = State::default();
    let mut values = program.read(&Asked::new(wanted(None, &state, room), None).view);
    let mut asked = Asked::new(wanted(Some(&values), &state, room), None);
    values = program.read(&asked.view);
    let mut margins = vec![asked.margin];
    let max = Plan::new(&values, &state, room).max_scroll();
    for line in (lines..=max).step_by(lines) {
        let plan = Plan::new(&values, &state, room);
        state.scroll_to(&plan, line);
        if !asked.is_enough(wanted(Some(&values), &state, room)) {
            asked = Asked::new(wanted(Some(&values), &state, room), None);
            margins.push(asked.margin);
            // With the old values as with the new ones.
            assert!(asked.is_enough(wanted(Some(&values), &state, room)));
            values = program.read(&asked.view);
        }
        for _ in 0..3 {
            let now = wanted(Some(&values), &state, room);
            assert!(asked.is_enough(now), "line {line} of {room:?}");
            assert_eq!(Asked::new(now, None).view, Asked::new(now, None).view);
        }
        assert!(super::super::layout::covers(&values, &state, room, &STEADY));
    }
    (max, margins)
}

/// As long as there is room for half a screen above and below, the page moves by a quarter of the
/// screen at least before anything is asked for. With less room it is that much less, and without
/// any there is one question for each array that comes into view.
#[test]
fn a_question_comes_only_when_half_of_the_margin_is_used() {
    let program = Program::main(NAMES.map(|name| (name, grid(20, 300))));
    let mut seen = Vec::new();
    for width in [60, 300, 1000] {
        for height in [10, 60, 100] {
            for lines in [1, 3] {
                let room = Room { width, height };
                let (max, margins) = scrolled(&program, room, lines);
                let least = *margins.iter().min().unwrap();
                // An array is asked for as a whole, and each has 7 lines.
                let step = (least / 2).max(7);
                let context = format!("{room:?}, {lines}: {margins:?}");
                assert!(margins.len() <= 2 + max / step, "{max} lines, {context}");
                assert!(margins.iter().all(|margin| *margin <= height / 2));
                seen.push(least == height / 2);
                seen.push(least > 0);
            }
        }
    }
    // Every case was there.
    let full = seen.iter().step_by(2).filter(|it| **it).count();
    let none = seen.iter().skip(1).step_by(2).filter(|it| !**it).count();
    assert!(
        full > 0 && none > 0,
        "{full} with all of it, {none} without any"
    );
}

/// What GDB gives is known before, so nothing is asked for when an array gets longer or shorter.
#[test]
fn a_length_that_changes_asks_for_nothing() {
    let room = Room {
        width: 48,
        height: 30,
    };
    let of = |rows: u64, columns: u64, length: u64| {
        Program::main([
            ("a", row(0..length)),
            ("dp", grid(rows, columns)),
            ("G", grid(rows + 1, 4)),
        ])
    };
    for (place, column) in [(0, 0), (40, 7), (95, 90), (500, 500)] {
        let mut state = State::default();
        for name in ["a", "dp", "G"] {
            let array = ArrayState {
                row: place,
                column: Column::From(column),
                ..ArrayState::default()
            };
            state.set_array(&key("main", name), array);
        }
        let program = of(100, 100, 200);
        let values = program.read(&Asked::new(wanted(None, &state, room), None).view);
        let mut asked = Asked::new(wanted(Some(&values), &state, room), None);
        let mut asks = 0;
        for (rows, columns, length) in [
            (100, 100, 200),
            (99, 100, 200),
            (101, 101, 201),
            (3, 100, 199),
            (0, 0, 0),
            (1, 1, 1),
            (50, 2, 30),
            (1000, 300, 5000),
            (100, 100, 200),
        ] {
            let program = of(rows, columns, length);
            for _ in 0..2 {
                let values = program.read(&asked.view);
                let covers = super::super::layout::covers(&values, &state, room, &STEADY);
                assert!(covers, "{rows} × {columns}, {length} at {place}");
                let now = wanted(Some(&values), &state, room);
                if !asked.is_enough(now) {
                    asked = Asked::new(now, None);
                    asks += 1;
                }
            }
        }
        assert_eq!(asks, 0, "at {place}, {column}");
    }
}

/// atc knows no type before the first answer, and that already has what is on the screen: a bitset
/// from its right end. What nobody moved is no question for one array only.
#[test]
fn the_first_answer_has_the_end_at_which_an_array_begins() {
    let digits = |count: usize| "01101".repeat(count / 5);
    let of = |length: usize| {
        Program::main([
            ("a", row(0..length as u64)),
            ("b", bitset(digits(length))),
            ("c", Whole::Line("x·y".repeat(length))),
            ("d", marked(BITS, Whole::Board(vec![digits(length); 9]))),
            ("e", marked(HEAP, grid(4, 7))),
        ])
    };
    for width in [1, 20, 48, 300] {
        let room = Room { width, height: 40 };
        let state = State::default();
        let asked = Asked::new(wanted(None, &state, room), None);
        assert!(asked.view.parts.is_empty());
        for length in [1000, 5, 300, 0, 40, 100_000] {
            let values = of(length).read(&asked.view);
            let covers = super::super::layout::covers(&values, &state, room, &STEADY);
            assert!(covers, "{length} in {width}");
            let now = wanted(Some(&values), &state, room);
            let next = Asked::new(now, None);
            assert!(next.view.parts.values().all(|part| part.column.is_none()));
            let values = of(length).read(&next.view);
            assert!(next.is_enough(wanted(Some(&values), &state, room)));
        }
    }

    // A place in it, also at the left end, is one like that of any other array.
    let room = Room {
        width: 48,
        height: 30,
    };
    for column in [Column::From(0), Column::From(77), Column::From(990)] {
        let mut state = State::default();
        for name in ["b", "d"] {
            let array = ArrayState {
                column,
                ..ArrayState::default()
            };
            state.set_array(&key("main", name), array);
        }
        let asked = Asked::new(wanted(None, &state, room), None);
        let values = of(1000).read(&asked.view);
        assert!(super::super::layout::covers(&values, &state, room, &STEADY));
        let parts = &asked.view.parts;
        assert!(
            ["b", "d"]
                .iter()
                .all(|name| parts[&key("main", name)].column.is_some())
        );
        assert!(asked.is_enough(wanted(Some(&values), &state, room)));
    }
}

/// Everything on the screen is asked for, however much that is, and what is selected comes first.
#[test]
fn the_screen_comes_before_what_is_near_it() {
    let program = Program::main(NAMES.map(|name| (name, grid(100, 300))));
    let room = Room {
        width: 600,
        height: 20,
    };
    let mut state = State::default();
    let values = program.read(&Default::default());
    let plan = Plan::new(&values, &state, room);
    state.scroll_to(&plan, plan.blocks[5].start);
    let order = |state: &State| {
        let asked = Asked::new(wanted(Some(&values), state, room), None);
        let names = |keys: &[VariableKey]| {
            let name = |it: &VariableKey| NAMES.iter().position(|name| key("main", name) == *it);
            keys.iter().map(name).collect::<Option<Vec<_>>>().unwrap()
        };
        names(&asked.view.order)
    };
    // `e`, `f`, and `g` are visible.
    assert_eq!(order(&state), [4, 5, 6, 2, 3, 7, 8]);
    state.selected = Some(key("main", "g"));
    assert_eq!(order(&state), [6, 4, 5, 2, 3, 7, 8]);
    // Also one that is far away: the next `[` or `]` goes on from there.
    state.selected = Some(key("main", "z"));
    assert_eq!(order(&state), [25, 4, 5, 6, 2, 3, 7, 8]);

    // What was moved and is not there is asked for as well, for when its function is there again.
    let array = ArrayState {
        row: 40,
        column: Column::From(3),
        ..ArrayState::default()
    };
    state.set_array(&key("solve", "a"), array);
    let asked = Asked::new(wanted(Some(&values), &state, room), None);
    let part = asked.view.parts[&key("solve", "a")];
    assert_eq!((part.row, part.rows, part.column), (40, 5, Some(3)));
    let folded = ArrayState {
        is_folded: true,
        ..array
    };
    state.set_array(&key("solve", "a"), folded);
    let asked = Asked::new(wanted(Some(&values), &state, room), None);
    assert!(!asked.view.parts.contains_key(&key("solve", "a")));
    assert_eq!(asked.view.folded, [key("solve", "a")].into());
}

/// GDB reads a pair with an array in it among the arrays, so a visible one comes before what is not
/// on the screen. Nobody knows which pairs these are, and for the others the place makes no difference.
#[test]
fn pairs_on_the_screen_come_before_the_arrays_near_it() {
    let pair = || Whole::One(Kind::Pair, "(1, {2})".into());
    let program = Program::main([
        ("n", Whole::One(Kind::Number, "1".into())),
        ("p", pair()),
        ("a", grid(5, 5)),
        ("b", grid(5, 5)),
        ("c", grid(5, 5)),
    ])
    .called("solve", [("q", pair())]);
    let values = program.read(&Default::default());
    let order = |state: &State, height| {
        let room = Room { width: 80, height };
        Asked::new(wanted(Some(&values), state, room), None)
            .view
            .order
    };
    let main = |name| key("main", name);
    let mut state = State::default();
    assert_eq!(order(&state, 10), [main("p"), main("a"), main("b")]);
    state.selected = Some(main("b"));
    assert_eq!(order(&state, 10), [main("b"), main("p"), main("a")]);
    // Behind everything of `main`, the pair of the other function is there, and that of `main` is not.
    let room = Room {
        width: 80,
        height: 10,
    };
    let plan = Plan::new(&values, &state, room);
    state.scroll_to(&plan, plan.max_scroll());
    let seen = order(&state, 10);
    assert!(seen.contains(&key("solve", "q")), "{seen:?}");
    assert!(!seen.contains(&main("p")), "{seen:?}");
}
