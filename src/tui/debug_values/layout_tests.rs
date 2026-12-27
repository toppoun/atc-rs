use super::super::asked::{Asked, Wanted};
use super::super::program::{Program, Whole, key, number, row, table, texts};
use super::super::steady::Steady;
use super::*;
use crate::debugger::{FunctionKey, ViewSize};

/// Nothing moves.
static STEADY: Steady = Steady::new();

/// A program on the screen, where the user moved, folded, and selected arrays.
struct Screen {
    program: Program,
    state: State,
    room: Room,
}

impl Screen {
    fn new(program: Program, width: usize) -> Self {
        Self {
            program,
            state: State::default(),
            room: Room { width, height: 40 },
        }
    }

    fn choose(mut self, name: &str) -> Self {
        self.state.selected = Some(key("main", name));
        self
    }

    fn at(mut self, name: &str, row: u64, column: u64) -> Self {
        let key = key("main", name);
        let mut array = self.state.array(&key);
        (array.row, array.column) = (row, Column::From(column));
        self.state.set_array(&key, array);
        self
    }

    fn high(mut self, name: &str, height: Height) -> Self {
        let key = key("main", name);
        let mut array = self.state.array(&key);
        array.height = height;
        self.state.set_array(&key, array);
        self
    }

    fn fold(mut self, name: &str) -> Self {
        let key = key("main", name);
        let mut array = self.state.array(&key);
        array.is_folded = !array.is_folded;
        self.state.set_array(&key, array);
        self
    }

    /// What GDB reads for this screen: at first it is not known how long the arrays are.
    fn values(&self) -> Values {
        fn wanted<'a>(screen: &'a Screen, values: Option<&'a Values>) -> Wanted<'a> {
            Wanted {
                values,
                state: &screen.state,
                room: screen.room,
                steady: &STEADY,
                size: ViewSize::of_area(screen.room.width as u16),
            }
        }
        let mut asked = Asked::new(wanted(self, None), None);
        let mut values = self.program.read(&asked.view);
        for _ in 0..3 {
            if asked.is_enough(wanted(self, Some(&values))) {
                return values;
            }
            asked = Asked::new(wanted(self, Some(&values)), None);
            values = self.program.read(&asked.view);
        }
        panic!("something is always missing");
    }

    fn page_of(&self, values: &Values, is_late: bool) -> Page {
        self.page_with(values, is_late, None)
    }

    /// The same while the mouse is there.
    fn page_with(&self, values: &Values, is_late: bool, active: Option<Active<'_>>) -> Page {
        page(Input {
            values,
            state: &self.state,
            room: self.room,
            steady: &STEADY,
            is_late,
            active,
            told: None,
        })
    }

    fn page(&self) -> Page {
        let values = self.values();
        assert!(
            covers(&values, &self.state, self.room, &STEADY),
            "something is missing"
        );
        self.page_of(&values, false)
    }

    fn lines(&self) -> Vec<String> {
        text(&self.page())
    }

    #[track_caller]
    fn assert(&self, expected: &str) {
        let expected: Vec<_> = expected.trim_matches('\n').lines().collect();
        let lines = self.lines();
        assert_eq!(lines, expected, "\n{}\n", lines.join("\n"));
    }
}

/// The lines without what is empty at their end and at the end of the page.
fn text(page: &Page) -> Vec<String> {
    let mut lines: Vec<_> = (page.lines.iter())
        .map(|line| line.to_string().trim_end().to_owned())
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

fn entry<'a>(page: &'a Page, name: &str) -> &'a Entry {
    let block = BlockKey::Variable(key("main", name));
    (page.entries.iter())
        .find(|entry| entry.block == block)
        .unwrap()
}

/// The text of a line that is not gray.
fn plain(line: &Line<'_>) -> String {
    (line.spans.iter())
        .filter(|span| span.style != GRAY)
        .map(|span| &*span.content)
        .collect()
}

fn board<const N: usize>(rows: [&str; N]) -> Whole {
    Whole::Board(texts(rows))
}

/// The example of the specification.
#[test]
fn the_variables_of_main_look_as_agreed() {
    let program = Program::main([
        ("n", number(4)),
        ("a", row([1, 2, 0, 2, 3])),
        ("m", number(5)),
        (
            "dp",
            table([
                vec![9, 9, 0, 1, 2, 3, 123456, 9],
                vec![9, 9, 10, 10000, 30, 40, 5, 9],
                vec![9, 9, 15, -1, 350, 99999, 5, 9],
            ]),
        ),
        ("ans", number(12)),
        (
            "G",
            table([vec![1, 2, 3], vec![0], vec![], vec![0, 4, 5, 6]]),
        ),
    ]);
    let screen = Screen::new(program, 41).choose("dp").at("dp", 0, 2);
    screen.assert(
        "
main
  n = 4    m = 5    ans = 12

  a = {1, 2, 0, 2, 3}

  dp                       cols 2–5 / 8
  0 │ …  0      1    2      3  …
  1 │ … 10  10000   30     40  …
  2 │ … 15     -1  350  99999  …

  G
  0 │ 1  2  3
  1 │ 0
  2 │ {}
  3 │ 0  4  5  6
",
    );
    let page = screen.page();
    // Everything that is no value can be told from one.
    assert_eq!(plain(&page.lines[6]), "   0      1    2      3");
    assert_eq!(plain(&page.lines[5]).trim_end(), "  dp");
    assert_eq!(plain(&page.lines[13]).trim_end(), "");
    let lines = |name| entry(&page, name).lines.clone();
    assert_eq!([lines("a"), lines("dp"), lines("G")], [3..4, 5..9, 10..15]);
    let dp = entry(&page, "dp");
    assert_eq!((dp.columns.shown.clone(), dp.columns.total), (2..6, 8));
    // An empty line is behind the last table as well.
    assert_eq!((page.scroll, page.total), (0, 16));
}

#[test]
fn main_is_above_the_function_in_which_the_program_stopped() {
    let main = || {
        Program::main([
            ("n", number(1)),
            ("todo", Whole::Unsupported),
            ("a", row([1])),
            ("seen", Whole::Unsupported),
        ])
    };
    let program = main().called(
        "solve",
        [
            ("c", Whole::One(Kind::Character, "'x'".into())),
            ("s", Whole::One(Kind::Text, "\"abc\"".into())),
            ("p", Whole::One(Kind::Pair, "(1, 2)".into())),
            ("bad", Whole::Unreadable),
            ("t", Whole::One(Kind::Text, "\"\"".into())),
            ("late", Whole::Late(row([1]).into())),
            ("ok", Whole::One(Kind::Bool, "true".into())),
            ("g", table([vec![1]])),
            ("last", row([2])),
        ],
    );
    // Lines of one variable each need no blank one between them.
    Screen::new(program, 40).assert(
        "
main
  n = 1

  a = {1}

  todo, seen (unsupported)

solve
  c = 'x'    p = (1, 2)    ok = true

  s = \"abc\"
  bad (unreadable)
  t = \"\"
  late (limit exceeded)

  g
  0 │ 1

  last = {2}
",
    );

    // Without any variables, and where `main` is too far away.
    Screen::new(Program::main([]), 40).assert("main");
    let mut deep = Program::default().called("dfs", [("v", number(3))]);
    deep.is_too_deep = true;
    Screen::new(deep, 40).assert(
        "
main
  (unreadable: too deep)

dfs
  v = 3
",
    );
    // Where no function of the source runs.
    assert_eq!(Screen::new(Program::default(), 40).page(), Page::default());
}

#[test]
fn what_does_not_fit_on_a_line_goes_on_in_the_next_one() {
    let numbers = [("a", 1), ("bb", 22), ("ccc", 333), ("d", 4)];
    let mut variables: Vec<_> = numbers.map(|(name, it)| (name, number(it))).into();
    let names = ["graph", "queue", "seen", "stack", "order"];
    variables.extend(names.map(|name| (name, Whole::Unsupported)));
    let screen = Screen::new(Program::main(variables), 24);
    screen.assert(
        "
main
  a = 1    bb = 22
  ccc = 333    d = 4

  graph, queue, seen,
  stack,
  order (unsupported)
",
    );
}

#[test]
fn a_row_is_as_wide_as_its_values_and_tells_where_it_goes_on() {
    let screen = |values: Vec<u32>, width| Screen::new(Program::main([("a", row(values))]), width);
    screen(vec![], 30).assert("main\n  a = {}");
    screen(vec![7, 1000, 7], 30).assert("main\n  a = {7, 1000, 7}");
    let count = |to: u32| (0..to).collect::<Vec<_>>();
    screen(count(200), 32).assert("main\n  a = {0, 1, 2, 3, 4, 5, 6, …}");
    let moved = screen(count(200), 32).at("a", 0, 37);
    moved.assert("main\n  a = {…, 37, 38, 39, 40, …}");
    // The last one is at the end, whatever was wanted.
    for wanted in [196, 199, 500] {
        let end = screen(count(200), 32).at("a", 0, wanted);
        end.assert("main\n  a = {…, 196, 197, 198, 199}");
    }

    // For a moment it tells where it is. That moves nothing, whether it is selected or not.
    let told = |screen: Screen| {
        let values = screen.values();
        let a = key("main", "a");
        let page = page(Input {
            values: &values,
            state: &screen.state,
            room: screen.room,
            is_late: false,
            steady: &STEADY,
            active: None,
            told: Some(&a),
        });
        text(&page)[1].clone()
    };
    let selected = screen(count(200), 32).at("a", 0, 37).choose("a");
    assert_eq!(selected.lines(), moved.lines());
    assert_eq!(told(selected), "  a = {…, 37, 38…  37–40 / 200");
    assert_eq!(told(screen(vec![7, 8], 32)), "  a = {7, 8}");
}

/// Nobody gets more rows than the others, also not the one that is selected.
#[test]
fn rows_are_limited_and_the_edge_tells_where_others_are() {
    let dp = |rows: u32| table((0..rows).map(|row| vec![row, 1]));
    let program = Program::main([("dp", dp(1000)), ("e", dp(6)), ("f", dp(5)), ("g", dp(2))]);
    let mut screen = Screen::new(program, 44).choose("dp").at("dp", 3, 0);
    screen.assert(
        "
main
  dp                       rows 3–7 / 1000
    3 ↑ 3  1
    4 │ 4  1
    5 │ 5  1
    6 │ 6  1
    7 ↓ 7  1

  e
  0 │ 0  1
  1 │ 1  1
  2 │ 2  1
  3 │ 3  1
  4 ↓ 4  1

  f
  0 │ 0  1
  1 │ 1  1
  2 │ 2  1
  3 │ 3  1
  4 │ 4  1

  g
  0 │ 0  1
  1 │ 1  1
",
    );
    // At the end the last row is the last line, wherever the user wanted to be.
    for row in [995, 998, 5000] {
        screen = screen.at("dp", row, 0);
        let lines = screen.lines();
        assert_eq!(lines[2], "  995 ↑ 995  1");
        assert_eq!(lines[6], "  999 │ 999  1");
        assert_eq!(entry(&screen.page(), "dp").rows.shown, 995..1000);
    }
    // The page is longer than the area.
    screen.room.height = 9;
    let page = screen.page();
    assert_eq!((page.lines.len(), page.total), (9, 26));
    assert_eq!(entry(&page, "e").lines, 8..9);
    assert_eq!(page.entries.len(), 3);
}

#[test]
fn a_column_is_as_wide_as_what_is_visible_of_it() {
    let table_of = |last: i64| {
        let mut rows: Vec<_> = (0..12).map(|row| vec![row % 3, 7]).collect();
        rows[11][0] = last;
        Program::main([("dp", table(rows))])
    };
    let line = |screen: Screen| screen.lines()[2].clone();
    // The wide one is not visible, then it is, and then it is a short one.
    assert_eq!(line(Screen::new(table_of(-1000), 40)), "   0 │ 0  7");
    let end = Screen::new(table_of(-1000), 40).at("dp", 7, 0);
    assert_eq!(line(end), "   7 ↑     1  7");
    let end = Screen::new(table_of(5), 40).at("dp", 7, 0);
    assert_eq!(line(end), "   7 ↑ 1  7");
}

#[test]
fn a_row_that_is_empty_differs_from_one_that_ends_before_the_visible_part() {
    let rows = [(0..12).collect(), vec![], vec![1, 2], (0..5).collect()];
    let screen = Screen::new(Program::main([("G", table(rows))]), 24)
        .choose("G")
        .at("G", 0, 4);
    screen.assert(
        "
main
  G      cols 4–7 / 12
  0 │ … 4  5  6  7  …
  1 │ {}
  2 │ …
  3 │ … 4
",
    );
}

#[test]
fn a_board_has_neither_quotes_nor_gaps() {
    let program = || {
        Program::main([
            ("s", board(["..#", "#..", "", "·x·"])),
            ("empty", board([])),
            ("G", table::<u32>([])),
        ])
    };
    let screen = Screen::new(program(), 30);
    screen.assert(
        "
main
  s
  0 │ ..#
  1 │ #..
  2 │ {}
  3 │ ·x·

  empty = {}
  G = {}
",
    );
    // What stands for another character cannot be taken for it.
    assert_eq!(plain(&screen.page().lines[5]).trim(), "x");

    // As wide as the area, and each character is a column.
    let long: String = ('a'..='z').collect();
    let program = Program::main([("s", board([&long, "abc"]))]);
    let screen = Screen::new(program.clone(), 20);
    screen.assert("main\n  s\n  0 │ abcdefghijk…\n  1 │ abc");
    let moved = Screen::new(program.clone(), 20).at("s", 0, 5);
    assert_eq!(moved.lines()[2..], ["  0 │ …fghijklmno…", "  1 │ …"]);
    let end = Screen::new(program, 20).at("s", 0, 25);
    assert_eq!(end.lines()[2..], ["  0 │ …pqrstuvwxyz", "  1 │ …"]);
}

#[test]
fn texts_and_pairs_are_aligned_to_the_left() {
    let rows = |texts: [[&str; 2]; 2]| {
        let row = |(at, row): (usize, [&str; 2])| (vec![at as u64], row.map(String::from).into());
        texts.into_iter().enumerate().map(row).collect()
    };
    let pairs = Whole::Table(
        Kind::Pair,
        rows([["(1, 2)", "(3, 4)"], ["(10, 20)", "(5, 6)"]]),
    );
    let flags = Whole::Table(Kind::Bool, rows([["1", "0"], ["0", "1"]]));
    Screen::new(Program::main([("p", pairs), ("ok", flags)]), 40).assert(
        "
main
  p
  0 │ (1, 2)    (3, 4)
  1 │ (10, 20)  (5, 6)

  ok
  0 │ 1  0
  1 │ 0  1
",
    );
}

#[test]
fn more_dimensions_have_their_indices_side_by_side() {
    let rows = |rows: &[(&[u64], &[u32])]| {
        let rows = rows.iter().map(|(at, row)| (at.to_vec(), texts(*row)));
        Whole::Table(Kind::Number, rows.collect())
    };
    // `dp[0]` is empty, `dp[1][1]` as well, and `dp[10]` is the last one.
    let dp = rows(&[
        (&[1, 0], &[5, 8, 2]),
        (&[1, 1], &[]),
        (&[2, 0], &[7]),
        (&[10, 3], &[1, 22, 3]),
    ]);
    let four = rows(&[(&[0, 0, 0], &[1]), (&[0, 1, 0], &[2])]);
    Screen::new(Program::main([("dp", dp), ("e", four)]), 40).assert(
        "
main
  dp
   1 0 │ 5   8  2
   1 1 │ {}
   2 0 │ 7
  10 3 │ 1  22  3

  e
  0 0 0 │ 1
  0 1 0 │ 2
",
    );
}

#[test]
fn wide_characters_and_long_values_stay_within_their_lines() {
    let text = |text: &str| Whole::One(Kind::Text, format!("\"{text}\""));
    let cells = |cells: [&str; 3]| cells.map(String::from).to_vec();
    let program = Program::main([
        ("名前", text("日本語の文字列はここで切れる")),
        (
            "t",
            Whole::Table(
                Kind::Text,
                vec![
                    (vec![0], cells(["\"あ\"", "\"b\"", "\"\""])),
                    (vec![1], cells(["\"c\"", "\"いう\"", "\"d\""])),
                ],
            ),
        ),
        ("a_name_that_is_longer_than_half_of_the_area", row([1, 2])),
    ]);
    Screen::new(program, 28).assert(
        "
main
  名前 = \"日本語の文字列は…

  t
  0 │ \"あ\"  \"b\"     \"\"
  1 │ \"c\"   \"いう\"  \"d\"

  a_name_that_i… = {1, 2}
",
    );
}

/// Whatever there is, wherever it is, and also if it is folded or not read yet: no line is wider than
/// the room, nothing is told of a part that was not read, and every line belongs to one variable.
#[test]
fn no_room_is_too_small() {
    let wide = 1_000_000_000_000_000_000_u64;
    let program = Program::main([
        ("n", number(wide)),
        ("s", Whole::One(Kind::Text, "\"漢字とtext\"".into())),
        ("a", row([1, wide, 3, wide, 5, 6, 7, 8, 9])),
        (
            "g",
            table((0..30).map(|row| vec![wide / (row + 1); row as usize])),
        ),
        ("b", board(["#..#..#..#..#..#", "", "##"])),
        ("m", Whole::Unsupported),
        ("x", Whole::Unreadable),
    ])
    .called("solve", [("late", Whole::Late(row([1]).into()))]);
    for width in 0..70 {
        for height in [0, 1, 7, 30] {
            for place in [0, 1, 4, 8, 15, 29, 1000] {
                for name in ["a", "g", "b"] {
                    // Folded, and with each kind of height.
                    for rows in [
                        None,
                        Some(Height::First),
                        Some(Height::Set(12)),
                        Some(Height::All),
                    ] {
                        let mut screen = Screen::new(program.clone(), width).choose(name);
                        screen = screen.at(name, place, place);
                        if let Some(height) = rows {
                            screen = screen.high(name, height);
                        } else {
                            screen = screen.fold(name);
                        }
                        screen.room.height = height;
                        let context = format!("{name} at {place} in {width} x {height}");
                        let values = screen.values();
                        assert!(
                            covers(&values, &screen.state, screen.room, &STEADY),
                            "{context}"
                        );
                        // As it is, scrolled to its end, and with what was read for the start.
                        let first = screen.program.read(&Default::default());
                        for (values, scroll) in
                            [(&values, 0), (&values, 14), (&values, 1000), (&first, 0)]
                        {
                            let plan = Plan::new(values, &screen.state, screen.room);
                            screen.state.scroll_to(&plan, scroll);
                            let block = BlockKey::Variable(key("main", name));
                            let at = |is_held| Active {
                                block: &block,
                                is_held,
                            };
                            for (is_late, active) in [
                                (false, None),
                                (true, None),
                                (false, Some(at(false))),
                                (true, Some(at(true))),
                            ] {
                                let page = screen.page_with(values, is_late, active);
                                assert!(page.lines.len() <= height, "{context}");
                                for line in &page.lines {
                                    assert!(line.width() <= width, "{context}: {line}");
                                }
                                for entry in &page.entries {
                                    assert!(entry.lines.end <= height, "{context}");
                                    assert!(entry.rail.end <= height, "{context}");
                                    assert!(entry.bar.end <= width, "{context}");
                                    let marks = [entry.expand, entry.reset];
                                    assert!(marks.iter().flatten().all(|at| *at < width));
                                    let heads = [entry.head, entry.edge];
                                    assert!(heads.iter().flatten().all(|at| *at < height));
                                    for part in [&entry.rows, &entry.columns] {
                                        assert!(part.shown.end <= part.total, "{context}");
                                    }
                                    // One element at least, if there is room and it was read.
                                    let is_empty = entry.columns.shown.is_empty();
                                    let is_read = width > 0 && !std::ptr::eq(values, &first);
                                    assert!(
                                        !is_empty || entry.columns.total == 0 || !is_read,
                                        "{context}: {entry:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Only the colour of its name tells which array is selected.
#[test]
fn the_name_of_the_array_that_was_chosen_has_another_colour() {
    let program = Program::main([
        ("n", number(1)),
        ("a", row([1])),
        ("g", table([vec![1]])),
        ("x", Whole::Unreadable),
    ]);
    let coloured = |chosen: Option<VariableKey>, folded: &[&str]| {
        let mut screen = Screen::new(program.clone(), 40);
        for name in folded {
            screen = screen.fold(name);
        }
        screen.state.selected = chosen;
        let page = screen.page();
        let spans = page.lines.iter().flat_map(|line| &line.spans);
        (spans.filter(|span| span.style == SELECTED))
            .map(|span| span.content.to_string())
            .collect::<Vec<_>>()
    };
    let main = |name| Some(key("main", name));
    assert_eq!(coloured(None, &[]), [""; 0]);
    assert_eq!(coloured(main("a"), &[]), ["a"]);
    assert_eq!(coloured(main("g"), &["g"]), ["g"]);
    // Its value cannot be read at the moment.
    assert_eq!(coloured(main("x"), &[]), ["x"]);
    // It is not there, it is one of another function, and it is no array any more.
    for gone in [main("b"), Some(key("solve", "a")), main("n")] {
        assert_eq!(coloured(gone, &[]), [""; 0]);
    }
}

/// What is folded has its size, without a look at what is in it.
#[test]
fn what_is_folded_tells_how_large_it_is() {
    let program = Program::main([
        ("n", number(1)),
        ("a", row(0..200)),
        ("dp", table((0..12).map(|_| 0..9).map(Vec::from_iter))),
        ("G", table([vec![1], vec![1, 2]])),
        ("s", board(["..", ".#"])),
        ("e", table::<u32>([])),
        ("b", row([1])),
    ])
    .called("solve", [("k", number(1)), ("v", row([1]))]);
    let mut screen = Screen::new(program, 40);
    for name in ["a", "dp", "G", "s", "e"] {
        screen = screen.fold(name);
    }
    let expected = "
main
  n = 1

▶ a  200

▶ dp  12 × 9

▶ G  2 × …

▶ s  2 × 2
▶ e  0
  b = {1}

solve
  k = 1

  v = {1}
";
    screen.assert(expected);
    let page = screen.page();
    assert_eq!(entry(&page, "dp").name_end, "▶ dp  12 × 9".chars().count());

    let values = screen.values();
    for function in ["main", "solve"] {
        let block = BlockKey::Title(FunctionKey::of(function));
        screen.state.toggle(&values, screen.room, &block);
    }
    screen.assert("▶ main  7 variables\n\n▶ solve  2 variables");
    // Before GDB knows it, and with one variable.
    let one = Screen::new(Program::main([("n", number(1))]), 40);
    let values = one.values();
    let mut folded = Screen::new(one.program.clone(), 40);
    let block = BlockKey::Title(FunctionKey::of("main"));
    folded.state.toggle(&values, folded.room, &block);
    assert_eq!(
        text(&folded.page_of(&values, false)),
        ["▶ main  1 variable"]
    );
    assert!(covers(&values, &folded.state, folded.room, &STEADY));
}

/// What was not read yet, what is empty, and what cannot be read all look different.
#[test]
fn what_is_missing_says_why() {
    let rows = (0..100).map(|row| if row == 51 { vec![] } else { vec![row; 60] });
    let program = Program::main([("dp", table(rows)), ("a", row(0..200))]);
    let mut screen = Screen::new(program, 40);
    let first = screen.values();
    screen = screen.at("dp", 50, 0).at("a", 0, 100);
    assert!(!covers(&first, &screen.state, screen.room, &STEADY));
    let lines = |values: &Values, is_late| text(&screen.page_of(values, is_late));
    assert_eq!(
        lines(&first, false),
        [
            "main", "  dp", "  50 ↑", "  51 │", "  52 │", "  53 │", "  54 ↓", "", "  a ="
        ]
    );
    let late = lines(&first, true);
    assert_eq!(late[2], "  50 ↑ Loading…");
    assert_eq!(late[6], "  54 ↓ Loading…");
    assert_eq!(late[8], "  a = Loading…");
    let there = lines(&screen.values(), true);
    assert!(there[2].starts_with("  50 ↑ 50  50"), "{there:?}");
    assert_eq!(there[3], "  51 │ {}");

    // The rows are there, and the columns are not.
    let screen = screen.at("dp", 0, 40);
    let page = screen.page_of(&first, true);
    assert_eq!(text(&page)[2], "   0 │ Loading…");
    assert!(entry(&page, "dp").columns.shown.is_empty());

    // It was folded when it was read, and it is open now.
    let folded = screen.fold("dp").fold("a");
    let values = folded.values();
    let open = folded.fold("dp").fold("a");
    assert!(!covers(&values, &open.state, open.room, &STEADY));
    assert_eq!(
        text(&open.page_of(&values, true)),
        ["main", "  dp  Loading…", "", "  a  Loading…"]
    );
}

#[test]
fn a_function_is_told_without_its_parameters() {
    let title = |name: &str| {
        super::title(&Function {
            key: FunctionKey::of("f"),
            name: name.into(),
            is_main: false,
            folded: None,
            variables: Vec::new(),
        })
    };
    for (name, expected) in [
        ("solve(int, std::vector<int> const&)", "solve"),
        ("solve", "solve"),
        ("Graph::dfs(int) const", "Graph::dfs"),
        ("get<int (*)(int)>(int)", "get<int (*)(int)>"),
        // Lambdas, as GDB 17.2 tells of them.
        ("operator()(int) const", "lambda"),
        ("operator()() const", "lambda"),
        ("operator()<int>(int) const", "lambda"),
        ("Less::operator()(int, int) const", "Less::operator()"),
        ("(anonymous namespace)::f(int)", "(anonymous namespace)::f"),
        ("(odd)", "(odd)"),
        ("", ""),
    ] {
        assert_eq!(title(name), expected);
    }
    let main = Function {
        key: FunctionKey::of("main"),
        name: "main(int, char**)".into(),
        is_main: true,
        folded: None,
        variables: Vec::new(),
    };
    assert_eq!(super::title(&main), "main");
}

/// The names that GDB 17.2 has for functions with the arguments of many solutions. The hook cuts them
/// off after 200 characters (`cut` in `gdb_values.py`), so that the parameters have no end.
#[test]
fn a_function_with_long_parameters_is_told_by_its_name_alone() {
    const STRING: &str =
        "std::__cxx11::basic_string<char, std::char_traits<char>, std::allocator<char> >";
    let vector = |of: &str| format!("std::vector<{of}, std::allocator<{of} > >");
    let strings = vector(STRING);
    let table = vector("std::vector<int, std::allocator<int> >");
    for (name, expected) in [
        (format!("solve(int, int, {strings})"), "solve"),
        (format!("bfs({strings}&, int, int)"), "bfs"),
        (format!("two({table}&, {table}&)"), "two"),
        (
            format!("Solver::dfs({strings} const&, {table} const&, int) const"),
            "Solver::dfs",
        ),
        (
            format!("(anonymous namespace)::hidden({strings}, int)"),
            "(anonymous namespace)::hidden",
        ),
        (format!("text<int>(int const&, {strings})"), "text<int>"),
        // A function among the parameters.
        (
            format!("raw(int (*)({strings}&, int, int), {strings}&)"),
            "raw",
        ),
        (
            format!("call(std::function<int ({strings}, int)>, {strings})"),
            "call",
        ),
        (format!("operator+(Edge const&, {strings})"), "operator+"),
        (
            format!("Less::operator()({strings} const&, {strings} const&) const"),
            "Less::operator()",
        ),
        (format!("operator()({strings}, int) const"), "lambda"),
        (
            format!(
                "operator()<main()::<lambda(auto:6, {strings}, int)> >\
                 (struct {{...}}, {strings}, int) const"
            ),
            "lambda",
        ),
        // One that returns a string and has none among its parameters.
        ("tag[abi:cxx11](int)".into(), "tag"),
        (format!("tag[abi:cxx11]({table}, {table})"), "tag"),
        ("Solver::tag[abi:cxx11](int) const".into(), "Solver::tag"),
        // One of a class in a function.
        (
            format!("Local::wide[abi:cxx11]({table}, {table})"),
            "Local::wide",
        ),
    ] {
        let sent = if name.len() <= 200 {
            name
        } else {
            format!("{}…", &name[..199])
        };
        let title = super::title(&Function {
            key: FunctionKey::of("f"),
            name: sent.clone(),
            is_main: false,
            folded: None,
            variables: Vec::new(),
        });
        assert_eq!(title, expected, "{sent}");
    }
}
