use super::super::asked::{Asked, Wanted};
use super::super::page::Column;
use super::super::program::{
    BITS, HEAP, Program, STACKED_COLUMNS, Whole, bitset, coming, key, keyed, marked, number, row,
    table, texts, without,
};
use super::super::steady::Steady;
use super::*;
use crate::debugger::{FunctionKey, ViewSize};

/// Nothing moves.
static STEADY: Steady = Steady::new();

/// Nothing is missing.
static NO_WAITS: Waits = Waits::new();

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
        page(self.input(values, is_late, active, &NO_WAITS))
    }

    fn input<'a>(
        &'a self,
        values: &'a Values,
        is_late: bool,
        active: Option<Active<'a>>,
        waits: &'a Waits,
    ) -> Input<'a> {
        Input {
            values,
            state: &self.state,
            room: self.room,
            steady: &STEADY,
            is_late,
            active,
            told: None,
            waits,
            is_given_up: false,
        }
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
            waits: &NO_WAITS,
            is_given_up: false,
        });
        text(&page)[1].clone()
    };
    let selected = screen(count(200), 32).at("a", 0, 37).choose("a");
    assert_eq!(selected.lines(), moved.lines());
    assert_eq!(told(selected), "  a = {…, 37, 38…  37–40 / 200");
    assert_eq!(told(screen(vec![7, 8], 32)), "  a = {7, 8}");
}

/// The other containers of the specification.
#[test]
fn containers_look_as_agreed() {
    let grid = || table([vec![9, 5], vec![7]]);
    let program = Program::main([
        ("a", row([1, 2, 3])),
        ("st", marked(STACKED_COLUMNS, row([5, 4, 3]))),
        ("pq", marked(HEAP, row([9, 5, 8, 1]))),
        ("s", Whole::Line("abc·····".into())),
        ("b", bitset("00101101")),
        ("no_heap", marked(HEAP, row::<u32>([]))),
        ("no_heaps", marked(HEAP, table::<u32>([]))),
        ("no_bits", bitset("")),
        ("no_word", Whole::Line(String::new())),
        ("sets", marked(BITS, board(["0001", "1000"]))),
        ("h", marked(HEAP, grid())),
        ("p", Whole::One(Kind::Pair, "(1, heap {9, 5})".into())),
    ]);
    let screen = Screen::new(program, 40);
    screen.assert(
        "
main
  p = (1, heap {9, 5})

  a = {1, 2, 3}
  st = {5, 4, 3}
  pq = heap {9, 5, 8, 1}
  s = abc·····
  b = 00101101
  no_heap = heap {}
  no_heaps = heap {}
  no_bits = {}
  no_word = {}

  sets
  0 │ 0001
  1 │ 1000

  h heap
  0 │ 9  5
  1 │ 7
",
    );
    // What cannot be drawn is not the same as a dot of the program, and `heap` is no value.
    let page = screen.page();
    let line = |start: &str| {
        let line = page
            .lines
            .iter()
            .find(|line| line.to_string().starts_with(start));
        plain(line.unwrap())
    };
    assert_eq!(line("  s = "), "  s = abc");
    assert_eq!(line("  pq = "), "  pq = {9, 5, 8, 1}");
    assert_eq!(line("  h "), "  h");

    // Folded, they are like all others.
    let mut folded = screen;
    for name in ["st", "pq", "s", "b", "no_heap", "sets", "h"] {
        folded = folded.fold(name);
    }
    folded.assert(
        "
main
  p = (1, heap {9, 5})

  a = {1, 2, 3}
▶ st  3
▶ pq  4
▶ s  8
▶ b  8
▶ no_heap  0
  no_heaps = heap {}
  no_bits = {}
  no_word = {}

▶ sets  2 × 4

▶ h  2 × …
",
    );
}

/// The bit 0 is the last one, and it is there as long as nobody moves the bitset.
#[test]
fn a_bitset_begins_at_its_right_end() {
    let digits: String = (0..1000)
        .map(|at| if at % 7 == 0 { '1' } else { '0' })
        .collect();
    let rows = (0..3).map(|at| digits[at..at + 100].to_owned()).collect();
    let program = Program::main([
        ("bb", bitset(digits.clone())),
        ("s", Whole::Line("0123456789".repeat(9))),
        ("v", marked(BITS, Whole::Board(rows))),
    ]);
    let screen = |width| Screen::new(program.clone(), width);
    let expected = "
main
  bb = …000100000010000001000000100000
  s = 0123456789012345678901234567890…

  v
  0 │ …0100000010000001000000100000010
  1 │ …1000000100000010000001000000100
  2 │ …0000001000000100000010000001000
";
    screen(40).assert(expected);
    // Every width ends with it, however narrow it is.
    for width in 12..90 {
        let page = screen(width).page();
        for (name, total) in [("bb", 1000), ("v", 100)] {
            let columns = &entry(&page, name).columns;
            assert_eq!(
                (columns.shown.end, columns.total),
                (total, total),
                "{width}"
            );
        }
        assert_eq!(entry(&page, "s").columns.shown.start, 0);
        assert!(
            page.lines[1]
                .to_string()
                .trim_end()
                .ends_with(&digits[999..])
        );
    }
    // From a place that the user chose, like every other array.
    let moved = screen(40).at("bb", 0, 0).at("s", 0, 11).at("v", 1, 3);
    moved.assert(
        "
main
  bb = 100000010000001000000100000010…
  s = …123456789012345678901234567890…

  v
  0 │ …000010000001000000100000010000…
  1 │ …000100000010000001000000100000…
  2 │ …001000000100000010000001000000…
",
    );
}

/// The numbers of the bits are over the first ones that are visible, so that the last ones stay, and
/// beside the name of a table where every range is.
#[test]
fn a_bitset_tells_the_numbers_of_its_bits() {
    let digits = "0110".repeat(250);
    let program = Program::main([
        ("bb", bitset(digits.clone())),
        ("s", Whole::Line("x".repeat(200))),
        (
            "v",
            marked(BITS, Whole::Board(vec![digits[..100].to_owned(); 9])),
        ),
        ("short", bitset("0101")),
    ]);
    let told = |screen: &Screen, name: &str, is_active: bool| {
        let values = screen.values();
        let key = key("main", name);
        let block = BlockKey::Variable(key.clone());
        let page = page(Input {
            values: &values,
            state: &screen.state,
            room: screen.room,
            is_late: false,
            steady: &STEADY,
            active: is_active.then_some(Active {
                block: &block,
                is_held: true,
            }),
            told: (!is_active).then_some(&key),
            waits: &NO_WAITS,
            is_given_up: false,
        });
        let head = entry(&page, name).head.unwrap();
        text(&page).get(head).cloned().unwrap_or_default()
    };
    let screen = Screen::new(program.clone(), 40);
    // Without it there would be 30 digits, and those that are left are the last 13 of them.
    assert_eq!(screen.lines()[1].len(), "  bb = …".len() + 30);
    for (is_active, mark) in [(false, " "), (true, "▼")] {
        let line = format!("{mark} bb = bits 29–0 / 1000 …0011001100110");
        assert_eq!(told(&screen, "bb", is_active), line);
    }
    assert!(told(&screen, "s", false).ends_with("x…  0–30 / 200"));
    assert_eq!(told(&screen, "short", false), "  short = 0101");
    let mut chosen = Screen::new(program.clone(), 40).choose("v");
    let head = |screen: &Screen| screen.lines()[4].clone();
    assert_eq!(head(&chosen), "  v     rows 0–4 / 9   bits 30–0 / 100");
    chosen = chosen.at("v", 0, 10);
    assert_eq!(head(&chosen), "  v    rows 0–4 / 9   bits 89–60 / 100");
    // At the left end those are over which nobody looks for, and both sides tell that there are more.
    let left = Screen::new(program.clone(), 40).at("bb", 0, 0);
    let line = told(&left, "bb", false);
    assert_eq!(line, "  bb = bits 999–970 / 1000 …110011001…");
    // Nothing that is visible is another bit than before.
    for width in 0..80 {
        for column in [None, Some(0), Some(500), Some(960), Some(999)] {
            let mut screen = Screen::new(program.clone(), width);
            if let Some(column) = column {
                screen = screen.at("bb", 0, column);
            }
            let plain = screen.lines().get(1).cloned().unwrap_or_default();
            let told = told(&screen, "bb", false);
            assert!(told.width() <= width, "{told}");
            let digits = |line: &str| {
                let is_digit = |it: &char| matches!(it, '0' | '1');
                let end = line.trim_end_matches('…').chars().rev();
                end.take_while(is_digit).collect::<String>()
            };
            let (all, left) = (digits(&plain), digits(&told));
            assert!(all.starts_with(&left), "{plain}\n{told}");
            assert_eq!(all.is_empty(), left.is_empty(), "{plain}\n{told}");
            assert_eq!(plain.ends_with('…'), told.ends_with('…'));
        }
    }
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
    assert_every_room_is_enough(&program, ["a", "g", "b"]);
}

/// The same for what has another beginning, or something else beside its name.
#[test]
fn no_room_is_too_small_for_the_other_containers() {
    let wide = 1_000_000_000_000_000_000_u64;
    let program = Program::main([
        ("s", bitset("0110100110010110")),
        ("t", Whole::Line("x·yz".repeat(5))),
        ("a", marked(HEAP, row([wide, 3, wide, 1]))),
        ("v", marked(BITS, board(["0110100110010110"; 30]))),
        ("h", marked(HEAP, table((0..9).map(|row| vec![wide; row])))),
    ]);
    assert_every_room_is_enough(&program, ["s", "t", "a"]);
    assert_every_room_is_enough(&program, ["v", "h", "a"]);
}

#[track_caller]
fn assert_every_room_is_enough(program: &Program, names: [&str; 3]) {
    for width in 0..70 {
        for height in [0, 1, 7, 30] {
            for place in [0, 1, 4, 8, 15, 29, 1000] {
                for name in names {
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

/// What GDB says of a gap stands in it. What is coming is empty at first, and has the same place then.
#[test]
fn a_gap_says_what_gdb_tells_of_it() {
    let rows = || table((0..4).map(|row| vec![row; 3]));
    let line = || row(5..8);
    let program = Program::main([
        ("n", coming(number(4))),
        ("m", number(5)),
        ("a", coming(line())),
        ("b", without(Missing::Coming, 0..1, line())),
        ("c", without(Missing::LimitExceeded, 0..1, line())),
        ("f", without(Missing::Coming, 1..3, rows())),
        ("g", without(Missing::LimitExceeded, 1..2, rows())),
        ("h", Whole::Without(None, 1..2, Box::new(rows()))),
    ]);
    let screen = Screen::new(program, 40);
    let values = screen.values();
    assert!(!covers(&values, &screen.state, screen.room, &STEADY));
    let gaps = gaps(&values, &screen.state, screen.room, &STEADY);
    assert!(gaps.is_read());
    assert_eq!(
        gaps.coming,
        ["n", "a", "b", "f"].map(|name| key("main", name))
    );

    let since = std::time::Instant::now();
    let waits = |is_told: bool| -> Waits {
        let wait = |key: &VariableKey| (key.clone(), Wait { since, is_told });
        gaps.coming.iter().map(wait).collect()
    };
    let lines = |waits: &Waits, is_given_up: bool| {
        text(&page(Input {
            is_given_up,
            ..screen.input(&values, false, None, waits)
        }))
    };
    let page = |gap: &str| {
        let small = format!("{gap:<8.8}");
        let [name, rest] = if gap.is_empty() {
            ["", ""]
        } else {
            ["  ", " "]
        };
        format!(
            "main\n  n = {small}    m = 5\n\n  a{name}{gap}\n  b ={rest}{gap}\n  c = (limit exceeded)\n\n  \
             f\n  0 │ 0  0  0\n  1 │{rest}{gap}\n  2 │{rest}{gap}\n  3 │ 3  3  3\n\n  \
             g\n  0 │ 0  0  0\n  1 │ (limit exceeded)\n  2 │ 2  2  2\n  3 │ 3  3  3\n\n  \
             h\n  0 │ 0  0  0\n  1 │ (unreadable)\n  2 │ 2  2  2\n  3 │ 3  3  3"
        )
    };
    for (waits, is_given_up, gap) in [
        (waits(false), false, ""),
        (waits(true), false, "Loading…"),
        (waits(true), true, "(limit exceeded)"),
    ] {
        let lines = lines(&waits, is_given_up);
        let expected = page(gap).replace("n = (limit e ", "n = (limit … ");
        assert_eq!(
            lines,
            expected.lines().collect::<Vec<_>>(),
            "\n{}\n",
            lines.join("\n")
        );
    }
}

/// A key stands before its row, and in its place is never a number: neither before it is read, nor when
/// nobody knows it. A key without any row is there as well.
#[test]
fn a_map_has_its_keys_before_its_rows() {
    let program = Program::main([(
        "m",
        keyed((0..100).map(|at| (at * 1000, if at % 3 == 1 { vec![] } else { vec![at; 3] }))),
    )]);
    let screen = Screen::new(program, 40);
    screen.assert(
        "
main
  m
     0 │ 0  0  0
  1000 │ {}
  2000 │ 2  2  2
  3000 │ 3  3  3
  4000 ↓ {}",
    );
    // From there it is not read yet.
    let values = screen.values();
    let screen = screen.at("m", 60, 0);
    for (is_late, loading) in [(false, ""), (true, " Loading…")] {
        let lines = text(&screen.page_of(&values, is_late));
        let expected = ["↑", "│", "│", "│", "↓"]
            .map(|edge| format!("{}{edge}{loading}", lines[2].split(['↑']).next().unwrap()));
        assert_eq!(lines[2..], expected, "{lines:?}");
        assert!(
            !lines[2..]
                .iter()
                .any(|line| line.contains(|it: char| it.is_ascii_digit()))
        );
    }

    // A map of maps. What of a key is not known is empty, and so is what the key has none of.
    let at = |keys: [Option<&str>; 2]| {
        keys.map(|key| key.map_or(Index::Nothing(()), |key| Index::Key(key.into())))
            .to_vec()
    };
    let program = Program::main([(
        "m",
        without(
            Missing::Coming,
            3..4,
            Whole::Keyed(vec![
                (at([Some("\"あ\""), Some("1")]), texts([7, 8])),
                (at([Some("\"あ\""), Some("200")]), texts([9])),
                (at([Some("\"b\""), None]), vec![]),
                (at([None, None]), texts([1])),
            ]),
        ),
    )]);
    let screen = Screen::new(program, 40);
    let lines = text(&screen.page_of(&screen.values(), true));
    assert_eq!(
        lines,
        [
            "main",
            "  m",
            "  \"あ\"   1 │ 7  8",
            "  \"あ\" 200 │ 9",
            "   \"b\"     │ {}",
            "           │ Loading…",
        ],
        "\n{}\n",
        lines.join("\n")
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
/// off after 200 characters (`cut` in `values_core.py`), so that the parameters have no end.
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
