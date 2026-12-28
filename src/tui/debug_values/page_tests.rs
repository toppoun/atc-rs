use super::super::program::{
    BITS, HEAP, Program, Random, STACKED_COLUMNS, STACKED_ROWS, Whole, bitset, key, marked, number,
    row, table,
};
use super::*;
use crate::debugger::Marks;

const ROOM: Room = Room {
    width: 40,
    height: 12,
};

fn read(program: &Program) -> Values {
    program.read(&Default::default())
}

fn grid(rows: u64) -> Whole {
    table((0..rows).map(|row| vec![row, 1]))
}

/// What is in the first line of the screen: something, and which line or which row of it.
fn top(values: &Values, state: &State) -> (BlockKey, Option<u64>, usize) {
    let plan = Plan::new(values, state, ROOM);
    let line = state.scroll(&plan);
    let block = (plan.blocks.iter())
        .rfind(|block| block.start <= line)
        .unwrap();
    let rows = block.rows_in(&(line..line + 1));
    let row = (!rows.is_empty()).then_some(rows.start);
    (
        block.key(),
        row,
        if row.is_some() { 0 } else { line - block.start },
    )
}

const NAMES: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

/// Tables and rows of any length, of which some are not declared, in one function or two.
fn any(random: &mut Random) -> Program {
    let variables = |random: &mut Random| {
        let mut all = vec![("n", number(1))];
        for name in NAMES {
            match random.below(6) {
                0 => {}
                1 => all.push((name, row(0..random.below(4)))),
                _ => all.push((name, grid(random.below(12)))),
            }
        }
        all
    };
    let mut program = Program::main([]);
    program.functions[0].1 = variables(random);
    if random.is_one_of(2) {
        let solve = ("solve", variables(random));
        program.functions.insert(0, solve);
    }
    program
}

fn height(random: &mut Random) -> Height {
    match random.below(3) {
        0 => Height::First,
        1 => Height::Set(1 + random.below(13)),
        _ => Height::All,
    }
}

/// Whatever else comes, goes, or changes its length: the line at the top is the same one, and also
/// once it is there again.
#[test]
fn what_is_at_the_top_stays_there() {
    let mut random = Random(1);
    let (mut stayed, mut came_back) = (0, 0);
    for _ in 0..2000 {
        let mut state = State::default();
        for name in NAMES {
            let array = ArrayState {
                is_folded: random.is_one_of(6),
                height: height(&mut random),
                row: random.below(12),
                ..ArrayState::default()
            };
            state.set_array(&key("main", name), array);
        }
        let first = read(&any(&mut random));
        let plan = Plan::new(&first, &state, ROOM);
        state.scroll_to(&plan, random.below(plan.lines as u64) as usize);
        let before = top(&first, &state);
        let length = |values: &Values, block: &BlockKey| {
            let plan = Plan::new(values, &state, ROOM);
            plan.find(block).map(|it| (it.rows.clone(), it.lines))
        };
        for _ in 0..5 {
            let values = read(&any(&mut random));
            if length(&values, &before.0) == length(&first, &before.0) && before.1.is_some() {
                assert_eq!(top(&values, &state), before);
                stayed += 1;
            }
            // Nothing that is not on the page is at the top.
            let plan = Plan::new(&values, &state, ROOM);
            assert!(state.scroll(&plan) < plan.lines.max(1));
        }
        assert_eq!(top(&first, &state), before);
        came_back += 1;
    }
    assert!(stayed > 500 && came_back == 2000, "{stayed}");
}

#[test]
fn what_is_gone_leaves_its_place_to_what_was_behind_it() {
    let of = |names: &[&'static str]| {
        let tables = names.iter().map(|name| (*name, grid(5)));
        read(&Program::main(tables.collect::<Vec<_>>()))
    };
    let all = of(&["a", "b", "c", "d"]);
    let mut state = State::default();
    let plan = Plan::new(&all, &state, ROOM);
    let b = plan.find(&BlockKey::Variable(key("main", "b"))).unwrap();
    // Its third row.
    state.scroll_to(&plan, b.start + 3);
    let top = |names: &[&'static str]| top(&of(names), &state);
    let block = |name| BlockKey::Variable(key("main", name));
    assert_eq!(top(&["a", "b", "c", "d"]), (block("b"), Some(2), 0));
    assert_eq!(top(&["b"]), (block("b"), Some(2), 0));
    assert_eq!(top(&["a", "c", "d"]), (block("c"), None, 0));
    assert_eq!(top(&["a", "d"]), (block("d"), None, 0));
    // Nothing is left of what was there: the end.
    let end = of(&["a"]);
    let plan = Plan::new(&end, &state, ROOM);
    assert_eq!(state.scroll(&plan), plan.max_scroll());
}

/// The lines of the screen, by what they are. A row stands for itself.
fn lines(values: &Values, state: &State) -> Vec<(BlockKey, usize)> {
    let plan = Plan::new(values, state, ROOM);
    let from = state.scroll(&plan);
    (plan.blocks.iter())
        .flat_map(|block| (block.start..block.end()).map(|line| (block.key(), line)))
        .filter(|(_, line)| (from..from + ROOM.height).contains(line))
        .map(|(key, line)| (key, line - from))
        .collect()
}

/// The name stays where it is, everything above it as well, and what was folded is as it was.
#[test]
fn folding_moves_only_what_is_below() {
    let mut random = Random(2);
    for _ in 0..1000 {
        let values = read(&any(&mut random));
        let mut state = State::default();
        for name in NAMES {
            let array = ArrayState {
                height: height(&mut random),
                row: random.below(12),
                ..ArrayState::default()
            };
            state.set_array(&key("main", name), array);
        }
        let plan = Plan::new(&values, &state, ROOM);
        state.scroll_to(&plan, random.below(plan.lines as u64) as usize);
        let before = (state.clone(), lines(&values, &state));
        // Something whose name is on the screen.
        let scroll = state.scroll(&plan);
        let names: Vec<_> = (plan.blocks.iter())
            .filter(|block| (scroll..scroll + ROOM.height).contains(&block.start))
            .filter(|block| block.array().is_some() || matches!(block.content, Content::Title(_)))
            .map(|block| (block.key(), block.start - scroll))
            .collect();
        if names.is_empty() {
            continue;
        }
        let (block, line) = names[random.below(names.len() as u64) as usize].clone();
        state.toggle(&values, ROOM, &block);
        let folded = lines(&values, &state);
        let above = |lines: &[(BlockKey, usize)]| {
            let above = lines.iter().filter(|(_, at)| *at <= line).cloned();
            above.collect::<Vec<_>>()
        };
        assert_eq!(above(&folded), above(&before.1));
        state.toggle(&values, ROOM, &block);
        assert_eq!(lines(&values, &state), before.1);
        for name in NAMES {
            let key = key("main", name);
            assert_eq!(state.array(&key), before.0.array(&key));
        }
    }
}

/// The keys and the mouse need only the lengths: 1000 rows take no longer than 5.
#[test]
fn an_array_takes_the_lines_that_it_shows() {
    for (rows, lines) in [(0, 1), (1, 3), (4, 6), (5, 7), (6, 7), (1000, 7)] {
        let values = read(&Program::main([("a", grid(rows)), ("b", row(0..3))]));
        for first in [0, 3, 995, 5000] {
            let mut state = State::default();
            let array = ArrayState {
                row: first,
                ..ArrayState::default()
            };
            state.set_array(&key("main", "a"), array);
            let plan = Plan::new(&values, &state, ROOM);
            let block = &plan.blocks[1];
            assert_eq!(block.lines, lines, "{rows}");
            let count = rows.min(5);
            let start = first.min(rows - count);
            assert_eq!(block.rows, start..start + count);
            assert_eq!(block.rows_in(&(0..plan.lines)), block.rows);
            assert!(block.rows_in(&(0..block.start + 1)).is_empty());
            // One empty line is between the two, whatever comes first.
            assert_eq!(plan.lines, 1 + lines + 1);
        }
    }
}

/// Wherever the screen is, the rows that were visible stay on their lines when all rows are shown,
/// and the first one is still the first one with the first height. A row goes to the line that is
/// asked for, and the page moves only if it is not on the page.
#[test]
fn a_change_of_the_height_keeps_the_rows_in_view() {
    let mut random = Random(3);
    let mut checked = [0; 3];
    for _ in 0..3000 {
        let values = read(&any(&mut random));
        let mut state = State::default();
        for name in NAMES {
            let array = ArrayState {
                height: height(&mut random),
                row: random.below(12),
                ..ArrayState::default()
            };
            state.set_array(&key("main", name), array);
        }
        let plan = Plan::new(&values, &state, ROOM);
        state.scroll_to(&plan, random.below(plan.lines as u64) as usize);
        let screen = plan.screen(&state);
        let arrays = plan.blocks.iter().filter(|block| !block.rows.is_empty());
        let visible: Vec<_> = arrays.filter(|it| !screen.rows(it).is_empty()).collect();
        if visible.is_empty() {
            continue;
        }
        let block = visible[random.below(visible.len() as u64) as usize];
        let array = block.array().unwrap().key.clone();
        let seen = screen.rows(block);
        // The line of the screen on which a row is.
        let line = |state: &State, row: u64| {
            let plan = Plan::new(&values, state, ROOM);
            let (block, screen) = (plan.find_array(&array).unwrap(), plan.screen(state));
            let line = block.start + 1 + (row - block.rows.start) as usize;
            let is_visible = screen.rows(block).contains(&row);
            is_visible.then(|| line - screen.lines.start)
        };

        let mut all = state.clone();
        all.expand(&values, ROOM, &array);
        let has_name = |state: &State| {
            let plan = Plan::new(&values, state, ROOM);
            let block = plan.find_array(&array).unwrap();
            plan.screen(state).is_stuck(block)
        };
        for row in seen.clone() {
            // Its name can need the first line now.
            let is_below_name = row == seen.start && has_name(&all) && !has_name(&state);
            if !is_below_name {
                assert_eq!(line(&all, row), line(&state, row));
                checked[0] += 1;
            }
        }

        let mut low = state.clone();
        low.reset_height(&values, ROOM, &array);
        let plan_low = Plan::new(&values, &low, ROOM);
        let block_low = plan_low.find_array(&array).unwrap();
        assert!(plan_low.screen(&low).lines.contains(&block_low.start));
        assert!(block_low.rows.contains(&seen.start));
        assert_eq!(
            block_low.rows.end - block_low.rows.start,
            block.total.min(5)
        );
        checked[1] += 1;

        let mut moved = state.clone();
        let row = random.below(block.total);
        moved.show_row(&values, ROOM, &array, row, screen.place(block));
        assert_eq!(moved.array(&array).height, state.array(&array).height);
        let first = screen.lines.start;
        let (plan_moved, before) = (Plan::new(&values, &moved, ROOM), line(&state, seen.start));
        let by = moved.scroll(&plan_moved).abs_diff(first);
        let count = block.rows.end - block.rows.start;
        let above = seen.start - block.rows.start;
        if (above..=block.total - count + above).contains(&row) {
            assert_eq!((by, line(&moved, row)), (0, before));
            checked[2] += 1;
        } else {
            assert!(by as u64 <= row.abs_diff(seen.start));
        }
    }
    assert!(checked.iter().all(|count| *count > 500), "{checked:?}");
}

/// A place at the end where an array begins is none, whether it is the first element or the bit 0.
#[test]
fn an_array_at_its_beginning_was_never_moved() {
    for (is_bits, start, end) in [
        (false, Column::From(0), Column::LAST),
        (true, Column::LAST, Column::From(0)),
    ] {
        let mut array = ArrayState::default();
        array.set_column(start, is_bits);
        assert_eq!(array, ArrayState::default());
        assert_eq!(array.asked_column(1000, 40, 21), None);
        for column in [end, Column::From(7), Column::Until(7)] {
            array.set_column(column, is_bits);
            assert_eq!(array.column, column);
            assert!(array.asked_column(1000, 40, 21).is_some());
        }
        array.set_column(start, is_bits);
        assert_eq!(array, ArrayState::default());
        let beginning = if is_bits {
            Start::Until(u64::MAX)
        } else {
            Start::From(0)
        };
        for length in [0, 1, 1000] {
            assert_eq!(array.start(length, 40, is_bits), beginning);
            // The rows move up and down, and it stays the beginning.
            array.keep(length / 2, length, 40);
            assert_eq!(array, ArrayState::default());
        }
    }
}

/// A place is forgotten only when the elements come from another end, for each direction on its own,
/// and never for something that has no direction.
#[test]
fn a_place_is_forgotten_with_the_order_that_it_is_for() {
    let grid = || table((0..9).map(|row| vec![row; 9]));
    let board = || Whole::Board(vec!["010".into(); 9]);
    let both = Marks {
        is_bits: true,
        ..STACKED_ROWS
    };
    let arrays = [
        ("vector", row(0..9)),
        ("heap", marked(HEAP, row(0..9))),
        ("text", Whole::Line("abc".into())),
        ("stack", marked(STACKED_COLUMNS, row(0..9))),
        ("bits", bitset("010")),
        ("grid", grid()),
        ("board", board()),
        ("stack of vectors", marked(STACKED_ROWS, grid())),
        ("vector of stacks", marked(STACKED_COLUMNS, grid())),
        ("vector of bits", marked(BITS, board())),
        ("stack of bits", marked(both, board())),
    ];
    let without = [
        ("number", number(1)),
        ("unsupported", Whole::Unsupported),
        ("unreadable", Whole::Unreadable),
        ("too much", Whole::Late(row(0..9).into())),
    ];
    // Of the rows and of the columns.
    let order = |name: &str| match name {
        "vector" | "heap" | "text" => (None, Some(Order::First)),
        "stack" => (None, Some(Order::Top)),
        "bits" => (None, Some(Order::Bits)),
        "grid" | "board" => (Some(Order::First), Some(Order::First)),
        "stack of vectors" => (Some(Order::Top), Some(Order::First)),
        "vector of stacks" => (Some(Order::First), Some(Order::Top)),
        "vector of bits" => (Some(Order::First), Some(Order::Bits)),
        "stack of bits" => (Some(Order::Top), Some(Order::Bits)),
        _ => (None, None),
    };
    let of = |value: &Whole| read(&Program::main([("a", value.clone())]));
    let a = key("main", "a");
    let place = ArrayState {
        height: Height::Set(7),
        row: 3,
        column: Column::From(2),
        ..ArrayState::default()
    };
    for (from, first) in &arrays {
        for (to, then) in arrays.iter().chain(&without) {
            let context = format!("{from}, then {to}");
            let mut state = State::default();
            state.set_array(&a, place);
            let first = of(first);
            state.note_orders(&first);
            assert_eq!(state.fit(&first), []);
            // What comes between them tells nothing: another variable, and one without a value.
            for (_, value) in &without {
                assert_eq!(state.fit(&of(value)), []);
                state.note_orders(&of(value));
            }
            assert_eq!(state.fit(&read(&Program::main([("b", row(0..3))]))), []);

            let then = of(then);
            let is_same = |before: Option<Order>, now: Option<Order>| {
                before.is_none() || now.is_none() || before == now
            };
            let (before, now) = (order(from), order(to));
            let (rows, columns) = (is_same(before.0, now.0), is_same(before.1, now.1));
            let is_fitted = !(rows && columns);
            assert_eq!(state.fit(&then).len(), usize::from(is_fitted), "{context}");
            let left = state.array(&a);
            assert_eq!(left.row, if rows { 3 } else { 0 }, "{context}");
            let column = if columns {
                place.column
            } else {
                Column::Unmoved
            };
            assert_eq!(left.column, column, "{context}");
            assert_eq!(left.height, Height::Set(7));
            // Once is enough, and it does not come back.
            assert_eq!(state.fit(&then), []);
            assert_eq!(state.fit(&first), []);
            assert_eq!(state.array(&a), left);
        }
    }
}
