use super::super::program::{Program, Whole, key, number, row, table, texts};
use super::*;
use crate::debugger::{ValuesView, ViewSize};

/// A program on the screen, where the user moved and selected arrays.
struct Screen {
    program: Program,
    places: BTreeMap<VariableKey, Position>,
    chosen: Option<VariableKey>,
    width: usize,
    height: usize,
}

impl Screen {
    fn new(program: Program, width: usize) -> Self {
        Self {
            program,
            places: BTreeMap::new(),
            chosen: None,
            width,
            height: 40,
        }
    }

    fn choose(mut self, name: &str) -> Self {
        self.chosen = Some(key("main", name));
        self
    }

    fn at(mut self, name: &str, row: u64, column: u64) -> Self {
        let place = Position { row, column };
        self.places.insert(key("main", name), place);
        self
    }

    /// With everything that is missing read as well.
    fn layout(&self) -> Layout {
        let size = ViewSize::of_area(self.width as u16);
        let mut view = ValuesView {
            is_visible: true,
            selected: self.chosen.clone(),
            positions: self.places.clone(),
            size,
        };
        for _ in 0..3 {
            let values = self.program.read(&view);
            let chosen = self.chosen.as_ref();
            let layout = layout(&values, &self.places, chosen, self.width, self.height);
            let before = view.clone();
            for array in &layout.arrays {
                let Some(asked) = view.positions.get_mut(&array.key) else {
                    continue;
                };
                let wanted = self.places[&array.key];
                let columns = if array.is_board {
                    size.width()
                } else {
                    size.columns()
                };
                let row = array.rows.missing(wanted.row, size.rows());
                let column = array.columns.missing(wanted.column, columns);
                asked.row = row.unwrap_or(asked.row);
                asked.column = column.unwrap_or(asked.column);
            }
            if view == before {
                return layout;
            }
        }
        panic!("something is always missing");
    }

    fn lines(&self) -> Vec<String> {
        let lines = self.layout().lines;
        lines
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect()
    }

    #[track_caller]
    fn assert(&self, expected: &str) {
        let expected: Vec<_> = expected.trim_matches('\n').lines().collect();
        let lines = self.lines();
        assert_eq!(lines, expected, "\n{}\n", lines.join("\n"));
    }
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
    let screen = Screen::new(program, 39).choose("dp").at("dp", 0, 2);
    screen.assert(
        "
main
  n = 4    m = 5    ans = 12

  a = {1, 2, 0, 2, 3}

▶ dp                       cols 2–5 / 8
  0 │ …  0      1    2      3  …
  1 │ … 10  10000   30     40  …
  2 │ … 15     -1  350  99999  …

  G
  0 │ 1  2  3
  1 │ 0
  2 │
  3 │ 0  4  5  6
",
    );
    let layout = screen.layout();
    // Everything that is no value can be told from one.
    assert_eq!(plain(&layout.lines[6]), "   0      1    2      3");
    assert_eq!(plain(&layout.lines[5]).trim_end(), "▶ dp");
    assert_eq!(layout.selected, Some(1));
    let lines: Vec<_> = (layout.arrays.iter()).map(|it| it.lines.clone()).collect();
    assert_eq!(lines, [3..4, 5..9, 10..15]);
    let dp = &layout.arrays[1];
    assert_eq!((dp.columns.shown.clone(), dp.columns.total), (2..6, 8));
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

▶ a = {1}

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
    assert_eq!(
        Screen::new(Program::default(), 40).layout(),
        Layout::default()
    );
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
    screen(vec![], 30).assert("main\n▶ a = {}");
    screen(vec![7, 1000, 7], 30).assert("main\n▶ a = {7, 1000, 7}");
    let count = |to: u32| (0..to).collect::<Vec<_>>();

    // Beside another one that is selected, the place is not told.
    let both = |a: Vec<u32>| Program::main([("a", row(a)), ("b", row(0..0))]);
    let screen_of_both = |width| Screen::new(both(count(200)), width).choose("b");
    screen_of_both(30).assert("main\n  a = {0, 1, 2, 3, 4, 5, 6, …}\n▶ b = {}");
    let moved = screen_of_both(30).at("a", 0, 37);
    moved.assert("main\n  a = {…, 37, 38, 39, 40, …}\n▶ b = {}");
    let selected = screen(count(200), 42).at("a", 0, 37);
    selected.assert("main\n▶ a = {…, 37, 38, 39, …}       37–39 / 200");

    // The last one is at the end, whatever was wanted.
    for wanted in [197, 199, 500] {
        let end = screen(count(200), 42).at("a", 0, wanted);
        end.assert("main\n▶ a = {…, 197, 198, 199}     197–199 / 200");
    }
}

#[test]
fn rows_are_limited_and_the_edge_tells_where_others_are() {
    let dp = |rows: u32| table((0..rows).map(|row| vec![row, 1]));
    let program = Program::main([("dp", dp(1000)), ("e", dp(6)), ("f", dp(5))]);
    let mut screen = Screen::new(program, 44).choose("dp").at("dp", 3, 0);
    screen.assert(
        "
main
▶ dp                        rows 3–12 / 1000
   3 ↑  3  1
   4 │  4  1
   5 │  5  1
   6 │  6  1
   7 │  7  1
   8 │  8  1
   9 │  9  1
  10 │ 10  1
  11 │ 11  1
  12 ↓ 12  1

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
",
    );
    // Never more than half of the area, but always as many as the others.
    for (height, rows) in [(40, 10), (20, 10), (16, 8), (11, 5), (4, 5)] {
        screen.height = height;
        let layout = screen.layout();
        assert_eq!(layout.arrays[0].lines.len(), 1 + rows, "{height}");
        assert_eq!(layout.arrays[1].lines.len(), 1 + 5, "{height}");
    }
    // At the end the last row is the last line.
    screen.height = 40;
    let mut screen = screen.at("dp", 998, 0);
    assert_eq!(screen.lines()[2..4], ["  990 ↑ 990  1", "  991 │ 991  1"]);
    assert_eq!(screen.lines()[11], "  999 │ 999  1");
    screen.chosen = Some(key("main", "e"));
    let layout = screen.layout();
    assert_eq!(layout.arrays[0].rows.shown, 995..1000);
    assert_eq!(layout.arrays[1].lines.len(), 1 + 6);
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
    assert_eq!(line(Screen::new(table_of(-1000), 40)), "  0 │ 0  7");
    let end = Screen::new(table_of(-1000), 40).at("dp", 2, 0);
    assert_eq!(line(end), "   2 ↑     2  7");
    let end = Screen::new(table_of(5), 40).at("dp", 2, 0);
    assert_eq!(line(end), "   2 ↑ 2  7");
}

#[test]
fn a_row_that_is_empty_differs_from_one_that_ends_before_the_visible_part() {
    let rows = [(0..12).collect(), vec![], vec![1, 2], (0..5).collect()];
    let screen = Screen::new(Program::main([("G", table(rows))]), 24).at("G", 0, 4);
    screen.assert(
        "
main
▶ G        cols 4–8 / 12
  0 │ … 4  5  6  7  8  …
  1 │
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
▶ s
  0 │ ..#
  1 │ #..
  2 │
  3 │ ·x·

  empty = {}
  G = {}
",
    );
    // What stands for another character cannot be taken for it.
    assert_eq!(plain(&screen.layout().lines[5]).trim(), "x");

    // As wide as the area, and each character is a column.
    let long: String = ('a'..='z').collect();
    let program = Program::main([("s", board([&long, "abc"]))]);
    let screen = Screen::new(program.clone(), 20);
    screen.assert("main\n▶ s   cols 0–12 / 26\n  0 │ abcdefghijklm…\n  1 │ abc");
    let moved = Screen::new(program.clone(), 20).at("s", 0, 5);
    assert_eq!(moved.lines()[2..], ["  0 │ …fghijklmnopq…", "  1 │ …"]);
    let end = Screen::new(program, 20).at("s", 0, 25);
    assert_eq!(end.lines()[2..], ["  0 │ …nopqrstuvwxyz", "  1 │ …"]);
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
▶ p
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
▶ dp
   1 0 │ 5   8  2
   1 1 │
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

▶ t
  0 │ \"あ\"  \"b\"     \"\"
  1 │ \"c\"   \"いう\"  \"d\"

  a_name_that_i… = {1, 2}
",
    );
}

/// Whatever there is and wherever it is: no line is wider than the room, a part that is shown was
/// read, and there is something of every array.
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
                    let mut screen = Screen::new(program.clone(), width).choose(name);
                    screen = screen.at(name, place, place);
                    screen.height = height;
                    let layout = screen.layout();
                    let context = format!("{name} at {place} in {width} x {height}");
                    for line in &layout.lines {
                        assert!(line.width() <= width, "{context}: {line}");
                    }
                    assert_eq!(layout.arrays.len(), 4, "{context}");
                    for array in &layout.arrays {
                        for part in [&array.rows, &array.columns] {
                            assert!(part.shown.start >= part.read.start, "{context}");
                            assert!(part.shown.end <= part.read.end, "{context}");
                            assert!(part.read.end <= part.total, "{context}");
                        }
                    }
                    let index = layout.selected.unwrap();
                    assert_eq!(layout.arrays[index].key, key("main", name), "{context}");
                    // Its longest visible row can end before what was read.
                    let has_some = !layout.arrays[index].columns.shown.is_empty();
                    assert!(has_some || name == "g" || width == 0, "{context}");
                }
            }
        }
    }
}

#[test]
fn the_mark_is_at_the_array_that_was_chosen_or_at_the_first_one() {
    let program = Program::main([("n", number(1)), ("a", row([1])), ("x", Whole::Unreadable)]);
    let selected = |chosen: Option<VariableKey>| {
        let mut screen = Screen::new(program.clone(), 40);
        screen.chosen = chosen;
        let layout = screen.layout();
        let key = layout
            .selected
            .map(|index| layout.arrays[index].key.clone());
        key.unwrap()
    };
    let main = |name| key("main", name);
    assert_eq!(selected(None), main("a"));
    assert_eq!(selected(Some(main("a"))), main("a"));
    // Its value cannot be read at the moment.
    assert_eq!(selected(Some(main("x"))), main("x"));
    // It is not there, it is one of another function, and it is no array any more.
    for gone in [main("b"), key("solve", "a"), main("n")] {
        assert_eq!(selected(Some(gone)), main("a"));
    }
}

#[test]
fn a_function_is_told_without_its_parameters() {
    let title = |name: &str| {
        super::title(&Function {
            name: name.into(),
            is_main: false,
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
        name: "main(int, char**)".into(),
        is_main: true,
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
            name: sent.clone(),
            is_main: false,
            variables: Vec::new(),
        });
        assert_eq!(title, expected, "{sent}");
    }
}

/// What has to be read so that the end of an array is at the edge.
#[test]
fn a_part_tells_what_was_not_read_for_it() {
    let part = |shown, read, total| Part { shown, read, total };
    // All from the wanted place on is there, or the wanted place is past the end.
    assert_eq!(part(10..14, 10..20, 100).missing(10, 10), None);
    assert_eq!(part(95..100, 90..100, 100).missing(99, 10), None);
    assert_eq!(part(0..3, 0..3, 3).missing(50, 10), None);
    // The array became shorter: something before could be shown.
    assert_eq!(part(50..52, 50..52, 52).missing(50, 10), Some(42));
    assert_eq!(part(50..50, 50..50, 20).missing(50, 10), Some(10));
    // It became longer, and the wanted place is there again.
    assert_eq!(part(11..12, 2..12, 100).missing(50, 10), Some(50));
    assert_eq!(part(5..9, 2..12, 13).missing(5, 10), None);
    assert_eq!(part(0..0, 0..0, 0).missing(5, 10), None);
}
