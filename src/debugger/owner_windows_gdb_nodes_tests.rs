//! The same for the containers whose elements lie in nodes of their own: `set`, `multiset`, `map`, and
//! `multimap`. GDB has to go from one node to the next, and remembers where they are as long as the
//! memory is the same. So these tests look at what comes while GDB still goes on, at what is left of
//! that after every change, and at nodes that hold something else than the type says.

use super::containers::DEBUG_HEADER;
use super::*;

/// The hook of the product with other limits in the shared part: each text and what stands in its place.
fn hook_with(core: &[(&str, &str)]) -> String {
    let mut text = VALUES_CORE.to_string();
    for (place, other) in core {
        assert_eq!(text.matches(place).count(), 1, "{place}");
        text = text.replace(place, other);
    }
    adapter::gdb_launch_hook_with_values(&text, VALUES)
}

impl Watching {
    /// What the front end asks for that has `parts` on its screen: the first row, how many of them,
    /// and the first column.
    fn look_at(&mut self, parts: &[(&VariableKey, u64, u16, u64)]) {
        self.view.parts = (parts.iter())
            .map(|(key, row, rows, column)| {
                let part = ArrayPart {
                    row: *row,
                    rows: *rows,
                    column: Some(*column),
                };
                ((*key).clone(), part)
            })
            .collect();
        self.view.seen = (parts.iter())
            .map(|(key, row, rows, _)| ((*key).clone(), (*row, *rows)))
            .collect();
        self.store.show(self.view.clone(), Instant::now());
    }

    /// Looks at every answer for the newest view at this stop, until nothing is coming any more.
    fn every_answer(&self, mut check: impl FnMut(&Values)) -> Arc<Values> {
        let (_, mut last) = self.first_answer(None);
        check(&last);
        until("everything that is coming", SOON, || {
            let Reading::Current(values) = self.snapshot().reading else {
                panic!("{:?}", self.snapshot());
            };
            if !Arc::ptr_eq(&values, &last) {
                check(&values);
                last = values;
            }
            (!is_coming(&last)).then(|| Arc::clone(&last))
        })
    }

    /// The same for so long, also if nothing is coming: GDB says nothing when it found that everything
    /// that is shown is right.
    fn every_answer_for(&self, time: Duration, mut check: impl FnMut(&Values)) -> Arc<Values> {
        let (_, mut last) = self.first_answer(None);
        check(&last);
        let end = Instant::now() + time;
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(1));
            let Reading::Current(values) = self.snapshot().reading else {
                panic!("{:?}", self.snapshot());
            };
            if !Arc::ptr_eq(&values, &last) {
                check(&values);
                last = values;
            }
        }
        last
    }

    fn set_breakpoints(&mut self, bare: &Bare, breakpoints: Value) {
        let source = json!({"path": bare.root.join("A.cpp")});
        let all = json!({"source": source, "breakpoints": breakpoints});
        let answer = self.stopped.dap.request("setBreakpoints", all);
        assert_eq!(answer["success"], true, "{answer}");
    }
}

/// The elements of an array on one line, each as its number of the turn or whatever else it is, and
/// where the first one of them is. `None` as long as none is there.
fn numbers_of(shown: &Shown) -> Option<(u64, Vec<i64>)> {
    let Shown::Row {
        first,
        cells,
        missing: None,
        ..
    } = shown
    else {
        return None;
    };
    let numbers = cells.iter().map(|cell| cell.parse().unwrap());
    Some((*first, numbers.collect()))
}

/// The header of atc, which writes what the screen has to show. It writes the elements of a map as pairs,
/// and the screen has a colon between the key and the value.
fn with_header(source: &str) -> String {
    let pair = "            print_value(output, element);\n";
    let with_colon = "            if constexpr (requires { typename T::mapped_type; }) {\n                \
        print_value(output, element.first);\n                output << \": \";\n                \
        print_value(output, element.second);\n            } else print_value(output, element);\n";
    let header = DEBUG_HEADER.replace("\r\n", "\n");
    assert_eq!(header.matches(pair).count(), 1);
    format!("{}{SAY}{source}", header.replace(pair, with_colon))
}

/// `SAY(name)` writes the value of a variable behind its name.
const SAY: &str = r#"
#include <bits/stdc++.h>
using namespace std;
#define SAY(name) (cerr << #name << ' ', atc_debug::detail::print_value(cerr, name), cerr << endl);
"#;

/// Values of any type, and a function that says what it has of one.
const MADE: &str = r#"
mt19937 rng(11);
int R(int n) { return (int)(rng() % n); }
template <class T> struct Make;
template <> struct Make<int> { static int of() { return R(50); } };
template <> struct Make<string> { static string of() { return string(R(4), char('a' + R(26))); } };
template <class A, class B> struct Make<pair<A, B>> { static pair<A, B> of() { A a = Make<A>::of(); return {a, Make<B>::of()}; } };
template <class... A> struct Make<tuple<A...>> { static tuple<A...> of() { return tuple<A...>{Make<A>::of()...}; } };
template <class T, size_t N> struct Make<array<T, N>> { static array<T, N> of() { array<T, N> a; for (auto& x : a) x = Make<T>::of(); return a; } };
#define ROWS(C, PUT) template <class T> struct Make<C<T>> { static C<T> of() { C<T> c; for (int n = R(4); n--;) c.PUT(Make<T>::of()); return c; } };
ROWS(vector, push_back) ROWS(deque, push_front) ROWS(queue, push) ROWS(stack, push) ROWS(set, insert) ROWS(multiset, insert)
#define MAPS(C) template <class A, class B> struct Make<C<A, B>> { static C<A, B> of() { C<A, B> c; for (int n = R(4); n--;) { A a = Make<A>::of(); c.emplace(a, Make<B>::of()); } return c; } };
MAPS(map) MAPS(multimap)
template <class T> void look() {
    T x = Make<T>::of();
    SAY(x)
    cerr.flush();  // LOOK
}
int main() {
"#;

/// Each with one place for its elements.
const OUTER: [&str; 12] = [
    "vector<#>",
    "deque<#>",
    "queue<#>",
    "stack<#>",
    "array<#, 2>",
    "set<#>",
    "multiset<#>",
    "map<int, #>",
    "map<#, int>",
    "multimap<string, #>",
    "pair<#, int>",
    "tuple<int, #, string>",
];

/// The text of a whole value as the header of atc writes it. What is too long ends with `…`.
fn said_of(shown: &Shown) -> String {
    let in_braces = |cells: &[String]| format!("{{{}}}", cells.join(", "));
    match shown {
        Shown::One { text, .. } => text.clone(),
        Shown::Row {
            length,
            cells,
            missing: None,
            ..
        } if cells.len() as u64 == *length => in_braces(cells),
        Shown::Table { array, .. } if array.is_whole && array.rows.len() as u64 == array.total => {
            let rows = array.rows.iter().map(|row| {
                let content = row.content.as_ref().expect("a row");
                assert_eq!(content.cells.len() as u64, content.length);
                match &row.indices[..] {
                    [Index::Key(key)] => format!("{key}: {}", in_braces(&content.cells)),
                    [Index::Number(_)] => in_braces(&content.cells),
                    other => panic!("{other:?}"),
                }
            });
            in_braces(&rows.collect::<Vec<_>>())
        }
        other => panic!("{other:?}"),
    }
}

/// Whether `shown` is `said`, with anything else where it has `…`.
fn is_said(shown: &str, said: &str) -> bool {
    let mut parts = shown.split('…');
    let Some(mut rest) = parts.next().and_then(|first| said.strip_prefix(first)) else {
        return false;
    };
    let mut parts = parts.collect::<Vec<_>>();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        let Some((_, behind)) = rest.split_once(part) else {
            return false;
        };
        rest = behind;
    }
    rest.ends_with(last)
}

/// Every container in every other one: the same elements in the same order as in the program itself.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_every_container_in_another_are_those_of_the_debug_header() {
    let _quiet = quiet();
    let mut types = Vec::new();
    for outer in OUTER {
        for inner in OUTER {
            let element = ["int", "string"][types.len() % 2];
            types.push(outer.replace('#', &inner.replace('#', element)));
        }
    }
    // Each of them twice: one can be empty by chance.
    let looks = types
        .iter()
        .map(|name| format!("    look<{name}>(); look<{name}>();\n"));
    let source = with_header(&format!("{MADE}{}}}\n", looks.collect::<String>()));
    let bare = Bare::of(&source);
    let mut watching = Watching::at(&bare, "", line_in(&source, "LOOK"));
    watching.view.size = ViewSize::of_area(200);
    watching.store.show(watching.view.clone(), Instant::now());
    let mut asking = Asking::new("every container in another");
    let errors = watching.errors.clone();
    let compared = |value: &Shown, name: &str| {
        let said = std::fs::read_to_string(&errors).unwrap();
        let said = said.lines().last().unwrap().strip_prefix("x ").unwrap();
        let shown = said_of(value);
        assert!(is_said(&shown, said), "{name}: {shown} is not {said}");
        !shown.contains('…')
    };
    let check = |answer: &Answer<'_>| {
        if let (Some(function), Some(value)) = (answer.function(0), answer.value(0, "x")) {
            compared(value, &function.name);
        }
    };
    let mut whole = 0;
    for at in 0..types.len() * 2 {
        let values = if at == 0 {
            watching.ask(&mut asking, |_| {}, check)
        } else {
            watching.ask_after(&mut asking, "continue", check)
        };
        let function = &values.functions[0];
        whole += u32::from(compared(&function.variables[0].value, &function.name));
    }
    eprintln!("{whole} of {} without `…`", types.len() * 2);
    assert!(whole > 200);
}

/// What tells containers of the same elements apart: the order, what counts as the same, and types
/// that only look different. Behind [`SAY`].
const ORDERS: &str = r##"
struct Far { int from = 0; bool operator()(int a, int b) const { return abs(a - from) < abs(b - from); } };
struct ByText { bool operator()(const string& a, const string& b) const { return a.size() < b.size(); } };
struct Held { set<int> in; };
bool falling(int a, int b) { return a > b; }
int all(const set<int>& constant, map<string, int>&& moved, set<int> copied) {
    SAY(constant) SAY(moved) SAY(copied)
    return constant.size() + copied.size();  // ARGUMENTS
}
int main() {
    set<int> s = {3, 1, 2}, empty, one = {7}; set<int, greater<int>> down = {3, 1, 2}; set<int, bool (*)(int, int)> by_function({3, 1, 2}, falling);
    auto last_digit = [](int a, int b) { return a % 10 < b % 10; }; set<int, decltype(last_digit)> by_lambda(last_digit); by_lambda = {31, 22, 13, 43}; int base = 5; auto held = [&base](int a, int b) { return (a ^ base) < (b ^ base); }; set<int, decltype(held)> by_reference({1, 2, 3, 4, 5}, held);
    set<int, Far> far({1, 5, 9, 4}, Far{5}); multiset<int, Far> both_sides({4, 6, 5, 4, 6}, Far{5}); multiset<int> same = {2, 1, 2, 2, 1}; set<string, ByText> lengths = {"ccc", "a", "bb", "xy"}; set<long long> large = {1ll << 40, -1}; const set<int> fixed = {4, 5};
    set<char> letters = {'b', 'a', '\n'}; set<bool> flags = {true, false}; set<double> parts = {.5, -1e9}; set<__int128> huge = {(__int128)1 << 100, 5}; set<unsigned char> bytes = {200, 3}; set<pair<int, char>> pairs = {{2, 'a'}, {1, 'b'}, {1, 'a'}}; set<tuple<int, string>> triples = {{2, "x"}, {1, "yy"}};
    map<int, int> m = {{2, 20}, {1, 10}}; map<string, int, greater<string>> names = {{"a", 1}, {"b", 2}, {"a\"b", 3}}; multimap<int, char> many = {{1, 'z'}, {1, 'a'}, {0, 'q'}, {1, 'z'}}; map<char, string> words = {{'k', "v"}, {'\t', ""}}; map<pair<int, int>, long long> cells = {{{1, 2}, 3}, {{0, 5}, 1ll << 50}}; map<string, string> texts = {{string(30, 'k'), string(30, 'v')}}; map<int, bool> none;
    map<int, vector<int>> lists = {{5, {1, 2}}, {6, {}}, {-1, {3}}}; map<string, set<int>> sets = {{"x", {2, 1}}, {"", {}}}; multimap<int, vector<int>> twice = {{1, {1}}, {1, {}}, {1, {2, 3}}}; map<int, map<int, int>> nested = {{1, {{2, 3}, {4, 5}}}, {7, {}}}; vector<set<int>> rows = {{2, 1}, {}, {3}}; set<vector<int>> ordered = {{2}, {1, 5}, {}}; set<set<int>> inside = {{3, 4}, {1}, {}};
    SAY(s) SAY(empty) SAY(one) SAY(down) SAY(by_function) SAY(by_lambda) SAY(by_reference) SAY(far) SAY(both_sides) SAY(same) SAY(lengths) SAY(large) SAY(fixed) SAY(letters) SAY(parts) SAY(huge) SAY(pairs) SAY(triples)
    SAY(m) SAY(names) SAY(many) SAY(words) SAY(cells) SAY(texts) SAY(none) SAY(lists) SAY(sets) SAY(twice) SAY(nested) SAY(rows) SAY(ordered) SAY(inside)
    map<int, vector<vector<int>>> grids = {{1, {{1, 2}, {3}}}, {2, {}}, {3, {{}}}}; map<int, vector<vector<char>>> chars = {{1, {{'#', '.'}, {'x'}}}, {2, {}}}; map<string, vector<string>> boards = {{"a", {"#.", "."}}, {"b", {}}}; map<int, map<string, vector<int>>> deep = {{1, {{"p", {1}}, {"q", {}}}}, {2, {}}}; vector<map<int, vector<int>>> graph(2); graph[0][4] = {7, 8}; graph[0][5]; map<int, int> of_array[2]; of_array[1][3] = 4;
    Held user = {{1}}; set<int>* pointer = &s; set<int>::iterator place = s.begin(); set<Held*> pointers; set<int>& reference = s; map<int, int*> to_pointers; auto [from, to] = *m.begin(); list<set<int>> other = {{1}}; tuple<set<int>, map<int, int>, int> held_by = {{1, 2}, {{3, 4}}, 5}; pair<map<string, int>, set<int>> beside = {{{"k", 1}}, {}};
    return user.in.size() + pointer->size() + *place + pointers.size() + all(s, {{"t", 1}}, one) + from + to + to_pointers.size() + other.size() == 0;  // ORDERS
}
"##;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_sets_and_maps_have_the_order_of_a_loop() {
    let _quiet = quiet();
    let source = with_header(ORDERS);
    let bare = Bare::of(&source);
    let mut watching = Watching::at(&bare, "", line_in(&source, "ORDERS"));
    let said = std::fs::read_to_string(&watching.errors).unwrap();
    assert_eq!(said.lines().count(), 32);
    let mut asking = Asking::new("sets and maps of any order");
    let others = [
        ("grids", "[4@0,0 1.0|2:1 2 / 1.1|1:3 / 2.|0: / 3.0|0:]"),
        ("bytes", "{3, 200}"),
        // As in any other array.
        ("flags", "{0, 1}"),
        ("boards", "[2@0,0 \"a\"|2:\"#.\" \".\" / \"b\"|0:]"),
        ("chars", "#[3@0,0 1.0|2:#. / 1.1|1:x / 2.|0:]"),
        ("deep", "[3@0,0 1.\"p\"|1:1 / 1.\"q\"|0: / 2.|0:]"),
        ("graph", "[2@0,0 0.4|2:7 8 / 0.5|0:]"),
        ("of_array", "[2@0,0 0|0: / 1|1:3: 4]"),
        ("user", "unsupported"),
        ("pointer", "unsupported"),
        ("place", "unsupported"),
        ("pointers", "unsupported"),
        ("reference", "{1, 2, 3}"),
        ("to_pointers", "unsupported"),
        ("from", "1"),
        ("to", "10"),
        ("other", "unsupported"),
        ("held_by", "({1, 2}, {3: 4}, 5)"),
        ("beside", "({\"k\": 1}, {})"),
    ];
    let size = ViewSize::of_area(200);
    watching.ask(
        &mut asking,
        |view| view.size = size,
        |answer| {
            for line in said.lines() {
                let (name, said) = line.split_once(' ').unwrap();
                if let Some(value) = answer.value(0, name) {
                    let shown = said_of(value);
                    assert!(is_said(&shown, said), "{name}: {shown} is not {said}");
                    assert_eq!(shown.contains('…'), ["texts", "huge"].contains(&name));
                }
            }
            for (name, wanted) in others {
                if let Some(value) = answer.value(0, name) {
                    assert_eq!(text(value), wanted, "{name}");
                }
            }
        },
    );
    drop(watching);

    let watching = Watching::at(&bare, "", line_in(&source, "ARGUMENTS"));
    assert_eq!(
        line_text(&watching.values().functions[0]),
        r#"all: constant={1, 2, 3} moved={"t": 1} copied={7}"#
    );
}

/// The element `k` of each is 3 * k, whatever the number of them.
const COUNTS: &str = r#"#include <bits/stdc++.h>
using namespace std;
template <class C> C of(int n) {
    C c;
    for (int k = 0; k < n; k++) {
        if constexpr (is_same_v<C, map<int, int>>) c.emplace_hint(c.end(), 3 * k, 3 * k); else c.insert(c.end(), 3 * k);
    }
    return c;
}
int main() {
    auto s1 = of<set<int>>(1), s40 = of<set<int>>(40), s200 = of<set<int>>(200), s201 = of<set<int>>(201), s1000 = of<set<int>>(1000), s1001 = of<set<int>>(1001), s30000 = of<set<int>>(30000);
    auto t201 = of<multiset<int>>(201), t1000 = of<multiset<int>>(1000), t1001 = of<multiset<int>>(1001); auto m200 = of<map<int, int>>(200), m201 = of<map<int, int>>(201), m1000 = of<map<int, int>>(1000), m1001 = of<map<int, int>>(1001), m30000 = of<map<int, int>>(30000);
    vector<set<int>> rows(40, of<set<int>>(1000)); map<int, map<int, int>> keyed; for (int k = 0; k < 40; k++) keyed[3 * k] = m1000;
    long long sum = 0;
    for (int i = 0; i < 1000; i++) {
        sum += i;  // COUNTS
    }
    return sum == 0;
}
"#;

/// Whether `cells` are the elements from `first` on. A map has each of them twice.
fn are_from(first: u64, cells: &[String]) -> bool {
    (first..).zip(cells).all(|(at, cell)| {
        let (key, value) = cell.split_once(": ").unwrap_or((cell, cell));
        key == value && key == (3 * at).to_string()
    })
}

/// Before and behind each number of elements at which something else is done: the first ones, the last
/// ones, and some between them.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_any_number_of_nodes_are_found_everywhere() {
    let _quiet = quiet();
    let bare = Bare::of(COUNTS);
    let mut watching = Watching::at(&bare, "", line_in(COUNTS, "COUNTS"));
    let first = watching.values();
    let variables = &first.functions[0].variables;
    let names = variables.iter().filter_map(|known| {
        let length = known.name[1..].parse::<u64>().ok()?;
        Some((known.name.clone(), known.key.clone(), length))
    });
    let names = names.collect::<Vec<_>>();
    assert_eq!(names.len(), 15);
    let mut asking = Asking::new("any number of nodes");
    for at in [0, 1, 170, 199, 970, 999, 1000, 15_000, u64::MAX] {
        let parts = names
            .iter()
            .map(|(_, key, length)| (key, 0, 5, at.min(*length)));
        watching.look_at(&parts.collect::<Vec<_>>());
        watching.ask(
            &mut asking,
            |_| {},
            |answer| {
                for (name, _, total) in &names {
                    let Some(value) = answer.value(0, name) else {
                        continue;
                    };
                    let Shown::Row {
                        length,
                        first,
                        cells,
                        ..
                    } = value
                    else {
                        panic!("{name}: {value:?}");
                    };
                    let wanted = at.min(total.saturating_sub(21));
                    assert_eq!((length, *first), (total, wanted), "{name}");
                    assert_eq!(cells.len() as u64, 21.min(*total), "{name}");
                    assert!(are_from(*first, cells), "{name}: {value:?}");
                }
            },
        );
    }
}

/// An ordinary solution with 40 rows of 1000 elements on the screen: all of them are checked in time, at
/// every stop, and none of them is ever taken away.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_many_rows_of_nodes_are_never_over_the_limit() {
    let _quiet = quiet();
    let bare = Bare::of(COUNTS);
    let mut watching = Watching::at(&bare, "", line_in(COUNTS, "COUNTS"));
    let first = watching.values();
    let keys = ["rows", "keyed"].map(|name| (name, named(&first, 0, name).key.clone()));
    for turn in 0..3 {
        for (name, key) in &keys {
            watching.look_at(&[(key, 0, 40, 0)]);
            // After half a second of work what is not checked would go away.
            let last = watching.every_answer_for(Duration::from_millis(900), |values| {
                let Shown::Table { array, .. } = &named(values, 0, name).value else {
                    panic!("{values:?}");
                };
                assert_eq!((array.total, array.rows.len()), (40, 40));
                for row in &array.rows {
                    let Some(content) = &row.content else {
                        assert_eq!(row.missing, Some(Missing::Coming), "{name} {row:?}");
                        continue;
                    };
                    assert_eq!(content.length, 1000);
                    assert!(are_from(0, &content.cells), "{name} {row:?}");
                }
                assert_eq!(shown(values, 0, "i"), turn.to_string());
            });
            assert!(!is_coming(&last));
        }
        assert!(watching.step("continue"));
    }
}

/// A set that takes long to go through, and something that runs for a while.
const LONG_WAY: &str = r#"#include <bits/stdc++.h>
using namespace std;
long long sink;
void spin(int ms) {
    auto end = chrono::steady_clock::now() + chrono::milliseconds(ms);
    while (chrono::steady_clock::now() < end) sink++;
}
int main() {
    set<int> s, near;
    for (int k = 0; k < 600000; k++) s.insert(s.end(), 3 * k);
    for (int k = 0; k < 300; k++) near.insert(near.end(), 3 * k);
    vector<int> v = {1, 2, 3};
    for (int i = 0; i < 100000; i++) {
        v[0] = i;  // LONG_WAY
        if (i % 2 == 1) spin(20);
    }
    return s.size() == 0;
}
"#;

/// Somebody looks at the far end of a large set while the program steps, goes on, is paused, and is
/// stopped. Nobody waits for that, the other values are there at once, and the first elements as well
/// when the user comes back.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_are_still_coming_hold_nothing_up() {
    let _quiet = quiet();
    let bare = Bare::of(LONG_WAY);
    let line = line_in(LONG_WAY, "LONG_WAY");
    let mut slowest = Duration::ZERO;
    for run in 0..2 {
        // The second one is a Restart: GDB was ended while it went on.
        let mut watching = Watching::at(&bare, "", line);
        let first = watching.values();
        let key = named(&first, 0, "s").key.clone();
        assert_eq!(shown(&first, 0, "i"), "0");
        watching.look_at(&[(&key, 0, 5, 599_979)]);
        let of = |values: &Values| {
            let value = &named(values, 0, "s").value;
            match value {
                Shown::Row {
                    length: 600_000,
                    first: 599_979,
                    missing: Some(Missing::Coming),
                    ..
                } => false,
                Shown::Row {
                    length: 600_000,
                    first,
                    cells,
                    missing: None,
                    ..
                } => {
                    assert!(are_from(*first, cells), "{value:?}");
                    true
                }
                _ => panic!("{value:?}"),
            }
        };
        let (_, values) = watching.first_answer(None);
        assert!(!of(&values), "it takes long");
        let mut i = 0;
        for turn in 0..12 {
            // At any moment of a piece, and between two of them.
            std::thread::sleep(Duration::from_millis(7 * turn));
            let asked = Instant::now();
            assert!(watching.step(if turn % 2 == 0 { "continue" } else { "next" }));
            let (_, values) = watching.first_answer(None);
            slowest = slowest.max(asked.elapsed());
            i = shown(&values, 0, "i").parse::<u32>().unwrap().max(i);
            assert_eq!(
                shown(&values, 0, "near").split(", 6, ").next(),
                Some("{0, 3")
            );
            assert!(!of(&values), "it was forgotten");
        }
        assert!(i >= 6, "{i}");

        // It runs, and the user lets it stop wherever it is.
        watching.set_breakpoints(&bare, json!([]));
        let thread = json!({"threadId": watching.stopped.thread});
        watching.stopped.dap.request("continue", thread);
        until("the program to run", SOON, || {
            (watching.snapshot().status == ValuesStatus::Running).then_some(())
        });
        let asked = Instant::now();
        assert!(watching.step("pause"));
        slowest = slowest.max(asked.elapsed());
        watching.set_breakpoints(&bare, json!([{"line": line}]));
        assert!(watching.step("continue"));

        // To the end of it, and then back to its start, which is there at once.
        if run == 1 {
            let last = watching.every_answer(|values| {
                of(values);
            });
            assert!(of(&last));
        }
        watching.look_at(&[(&key, 0, 5, 0)]);
        let (_, values) = watching.first_answer(None);
        assert!(of(&values), "{values:?}");

        watching.look_at(&[(&key, 0, 5, 300_000)]);
        watching.step("continue");
        let (_, values) = watching.first_answer(None);
        assert!(is_coming(&values));
        let Stopped { dap, gdb, .. } = &mut watching.stopped;
        let asked = Instant::now();
        dap.send("disconnect", json!({"terminateDebuggee": true}));
        until("the end of GDB", SOON, || gdb.try_wait().unwrap());
        slowest = slowest.max(asked.elapsed());
    }
    eprintln!("the slowest answer took {slowest:?}");
    assert!(slowest < Duration::from_secs(2), "{slowest:?}");
}

/// The first element of `s`, the first value of `m`, and the element 15000 of `far` have the number that
/// was given last, `turn`. Each change makes new nodes.
const CHANGED: &str = r#"#include <bits/stdc++.h>
using namespace std;
set<int> s, far; map<int, int> m; vector<set<int>> rows(3);
int *first, *inside, *value;
int change(int to) {
    s.erase(s.begin()); s.insert(to); m.erase(m.begin()); m[to] = to; rows[1].erase(rows[1].begin()); rows[1].insert(to);
    far.erase(far.find(*inside)); inside = const_cast<int*>(&*far.insert(15000000 + to).first);
    first = const_cast<int*>(&*s.begin()); value = &m.begin()->second;
    return to;
}
int main() {
    for (int k = 0; k < 20000; k++) far.insert(far.end(), 1000 * k);
    for (int k = 0; k < 600; k++) { s.insert(1000 * k); m[1000 * k] = 1000 * k; for (auto& row : rows) row.insert(1000 * k); }
    inside = const_cast<int*>(&*far.find(15000000)); change(0);
    set<int>&a = s, &b = far; map<int, int>& c = m; vector<set<int>>& d = rows;
    int turn = 0, sum = 0;
    while (true) {
        int given = turn;  // CHANGED
        change(given);
        sum += given;
    }
    return sum + a.size() + b.size() + c.size() + d.size() == 0;
}
"#;

/// The values change in every way there is, at any moment while GDB goes on with what is missing: with a
/// step, in a function that the editor calls, by another value for one of them, and in the memory. Nobody
/// sees an older one afterwards, and all of them are there in the end.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_nodes_are_forgotten_at_every_change() {
    let _quiet = quiet();
    let bare = Bare::of(CHANGED);
    let mut watching = Watching::at(&bare, "", line_in(CHANGED, "CHANGED"));
    let first = watching.values();
    let keys = ["a", "b", "c", "d"].map(|name| named(&first, 0, name).key.clone());
    let address = |watching: &mut Watching, name: &str| {
        let text = watching.evaluate(name);
        let text = text.as_str().unwrap();
        text[text.find("0x").expect("a pointer")..].to_string()
    };
    // What is there of the numbers: of `a`, of `b`, and of `c`, the key and the value.
    let numbers = |values: &Values| {
        let number = |name: &str| {
            let Shown::Row { cells, missing, .. } = &named(values, 0, name).value else {
                panic!("{values:?}");
            };
            assert_ne!(*missing, Some(Missing::LimitExceeded), "{values:?}");
            cells.first().cloned()
        };
        let parse = |text: &str| text.parse::<i64>().unwrap();
        let of_map = number("c");
        let of_map = of_map.as_ref().and_then(|cell| cell.split_once(": "));
        [
            number("a").map(|cell| parse(&cell)),
            number("b").map(|cell| parse(&cell) - 15_000_000),
            of_map.map(|(key, _)| parse(key)),
            of_map.map(|(_, value)| parse(value)),
        ]
    };
    let mut wanted = [0; 4];
    let (mut seen, mut came_in_parts) = (wanted, 0);
    let mut given = 0;
    for turn in 0..80_u64 {
        // Somewhere else, so that there is something to go on with, and back.
        let far = [15_000, 15_000, 18_000, 15_000][(turn % 4) as usize];
        watching.look_at(&[
            (&keys[0], 0, 5, 0),
            (&keys[1], 0, 5, far),
            (&keys[2], 0, 5, 0),
            (&keys[3], 0, 5, 0),
        ]);
        if turn % 3 > 0 {
            watching.every_answer(|_| {});
        } else {
            std::thread::sleep(Duration::from_millis(turn % 13));
        }
        watching.look_at(&[
            (&keys[0], 0, 5, 0),
            (&keys[1], 0, 5, 15_000),
            (&keys[2], 0, 5, 0),
            (&keys[3], 0, 5, 0),
        ]);
        std::thread::sleep(Duration::from_millis(turn % 7));
        given += 1;
        match turn % 5 {
            0 => {
                watching.evaluate(&format!("change({given})"));
                // For the editor the end of a call is a stop as well.
                watching.stopped.dap.event("stopped");
                wanted = [given; 4];
            }
            1 => {
                watching.evaluate(&format!("*first = {given}"));
                wanted[0] = given;
            }
            2 => {
                let place = address(&mut watching, "value");
                // The number as four bytes in base 64.
                let bytes = i32::try_from(given).unwrap().to_le_bytes();
                let data = [bytes[0] >> 2, (bytes[0] & 3) << 4 | bytes[1] >> 4];
                let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
                let data = data.map(|at| char::from(letters[usize::from(at)]));
                let data = format!("{}{}AAAA==", data[0], data[1]);
                let write = json!({"memoryReference": place, "data": data});
                let answer = watching.stopped.dap.request("writeMemory", write);
                assert_eq!(answer["success"], true, "{answer}");
                wanted[3] = given;
            }
            3 => {
                watching.evaluate(&format!("*inside = {}", 15_000_000 + given));
                wanted[1] = given;
            }
            _ => {
                watching.evaluate(&format!("turn = {given}"));
                // To the line behind `change(given);`.
                while {
                    assert!(watching.step("next"));
                    watching.line() != i64::from(line_in(CHANGED, "CHANGED")) + 2
                } {}
                wanted = [given; 4];
            }
        }
        let mut parts = 0;
        until(
            &format!("the values {wanted:?} of turn {turn}"),
            SOON,
            || {
                let Reading::Current(values) = watching.snapshot().reading else {
                    return None;
                };
                let found = numbers(&values);
                for (found, seen) in found.iter().zip(&mut seen) {
                    if let Some(found) = found {
                        assert!(*found >= *seen, "{found} after {seen} at turn {turn}");
                        *seen = *found;
                    }
                }
                parts += u32::from(is_coming(&values));
                let is_there = found == wanted.map(Some) && !is_coming(&values);
                if is_there && wanted[0] == given && wanted[1] == given {
                    let row = shown(&values, 0, "d");
                    assert!(
                        row.contains(&format!(" / 1|600:{given} 1000 2000 ")),
                        "{row}"
                    );
                }
                is_there.then_some(())
            },
        );
        came_in_parts += u32::from(parts > 0);
    }
    eprintln!("{came_in_parts} of 80 came in parts");
    assert!(came_in_parts > 20, "{came_in_parts}");
}

/// More to look through than GDB has the time for, if that is shorter than in the product.
const LIMITS: &str = r#"#include <bits/stdc++.h>
using namespace std;
set<int> of(int n) {
    set<int> c; for (int k = 0; k < n; k++) c.insert(c.end(), 3 * k);
    return c;
}
int main() {
    set<int> small = of(200), large = of(1001), middle = of(900), far = of(400000); vector<int> v(300); iota(v.begin(), v.end(), 0);
    vector<set<int>> rows(30, of(900));
    long long sum = 0;
    for (int i = 0; i < 1000; i++) {
        sum += i;  // LIMITS
    }
    return sum == 0;
}
"#;

/// What GDB has no time to check goes away again, and comes back once it is checked, without going to
/// and fro. That happens to nothing that needs no such check.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_are_not_checked_in_time_go_away() {
    let _quiet = quiet();
    let bare = Bare::of(LIMITS);
    let hook = hook_with(&[("NEAR_SECONDS = 0.5\n", "NEAR_SECONDS = 0.01\n")]);
    let mut watching = Watching::with(&bare, &hook, "", line_in(LIMITS, "LIMITS"));
    let first = watching.every_answer(|_| {});
    let keys = ["rows", "small", "large"].map(|name| named(&first, 0, name).key.clone());
    let [rows, small, large] = &keys;
    for turn in 0..3_u64 {
        // What was there of each row, one letter for each state in which it was.
        let mut states = vec![String::new(); 30];
        let (mut asked, mut limited, mut all_there) = (0_u32, 0, 0);
        while all_there < 3 {
            // The other columns of the sets beside it make it a new question.
            let column = u64::from(asked % 2);
            watching.look_at(&[
                (rows, 0, 30, 0),
                (small, 0, 5, column),
                (large, 0, 5, column),
            ]);
            let last = watching.every_answer_for(Duration::from_millis(60), |values| {
                let Shown::Table { array, .. } = &named(values, 0, "rows").value else {
                    panic!("{values:?}");
                };
                for (row, states) in array.rows.iter().zip(&mut states) {
                    let state = match (&row.content, row.missing) {
                        (Some(content), None) => {
                            assert!(content.length == 900 && are_from(0, &content.cells));
                            'v'
                        }
                        (None, Some(Missing::LimitExceeded)) => 'l',
                        (None, Some(Missing::Coming)) => 'c',
                        other => panic!("{other:?}"),
                    };
                    if !states.ends_with(state) {
                        states.push(state);
                    }
                }
                assert_eq!(shown(values, 0, "i"), turn.to_string());
                for name in ["small", "large", "v"] {
                    let value = &named(values, 0, name).value;
                    let (_, numbers) = numbers_of(value).unwrap_or_else(|| panic!("{value:?}"));
                    assert_eq!(numbers.len(), 21, "{name}");
                }
            });
            asked += 1;
            let Shown::Table { array, .. } = &named(&last, 0, "rows").value else {
                panic!("{last:?}");
            };
            let missing = array
                .rows
                .iter()
                .filter(|row| row.content.is_none())
                .count();
            limited += missing;
            all_there = if missing == 0 { all_there + 1 } else { 0 };
            assert!(asked < 300, "{missing} are still missing");
        }
        eprintln!("asked {asked} times, and {limited} rows were not there in time");
        assert!(limited > 0);
        for states in &states {
            // While it is looked for again there is nothing of it.
            let mut shown = states.replace('c', "").into_bytes();
            shown.dedup();
            assert!([&b"v"[..], b"vlv", b"lv"].contains(&&*shown), "{states}");
        }
        assert!(watching.step("continue"));
    }
}

/// The user spent all the time that there is for places far away. Then such a place does not come, but
/// where GDB was already is there, and so is the start of everything, until the program goes on.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_near_the_start_need_none_of_the_time_for_those_far_away() {
    let _quiet = quiet();
    let bare = Bare::of(LIMITS);
    let hook = hook_with(&[("MAX_SECONDS = 5.0\n", "MAX_SECONDS = 0.05\n")]);
    let mut watching = Watching::with(&bare, &hook, "", line_in(LIMITS, "LIMITS"));
    let first = watching.every_answer(|_| {});
    let keys = ["far", "large", "middle", "small", "rows"];
    let keys = keys.map(|name| named(&first, 0, name).key.clone());
    let [far, large, middle, small, rows] = &keys;
    for turn in 0..3 {
        watching.view.folded = [small.clone()].into();
        watching.look_at(&[(far, 0, 5, 399_900)]);
        let values = watching.every_answer(|values| {
            assert_eq!(shown(values, 0, "i"), turn.to_string());
            assert_eq!(shown(values, 0, "small"), "folded [Some(200)]");
        });
        let value = shown(&values, 0, "far");
        assert_eq!(value, "{}@399900 of 400000 LimitExceeded");
        // Once more: it does not wait again for what never comes.
        watching.look_at(&[(far, 0, 5, 399_901)]);
        let asked = Instant::now();
        let values = watching.every_answer(|_| {});
        assert!(shown(&values, 0, "far").ends_with(" LimitExceeded"));
        assert!(asked.elapsed() < Duration::from_secs(1));

        watching.view.folded.clear();
        let everything = [
            (far, 0, 5, 1_500),
            (large, 0, 5, 900),
            (middle, 0, 5, 800),
            (small, 0, 5, 100),
            (rows, 0, 30, 0),
        ];
        watching.look_at(&everything);
        let values = watching.every_answer(|_| {});
        for (name, at) in [
            ("far", 1_500),
            ("large", 900),
            ("middle", 800),
            ("small", 100),
        ] {
            let value = &named(&values, 0, name).value;
            let (first, numbers) = numbers_of(value).unwrap_or_else(|| panic!("{value:?}"));
            assert_eq!((first, numbers[0]), (at, 3 * at as i64), "{name}");
        }
        assert!(!shown(&values, 0, "rows").contains('?'));
        assert!(watching.step("continue"));
    }
}

/// One node of `s`, of `one[1]`, and of `near` is wrong, and the program did not notice it.
const WRONG: &str = r#"#include <bits/stdc++.h>
using namespace std;
set<int> of(int n) {
    set<int> c; for (int k = 0; k < n; k++) c.insert(c.end(), 3 * k);
    return c;
}
void spoil(set<int>& c, int at) {
    auto node = reinterpret_cast<uintptr_t*>(const_cast<int*>(&*next(c.begin(), at))) - 4;
    node[1] ^= 64;  // The one above it.
}
int called = 0;
int call() { return ++called; }
int main() {
    set<int> s = of(9000), right = of(9000), near = of(800); vector<set<int>> one(3, of(9000)); set<int>& same = s; int n = 5;
    spoil(s, 5000); spoil(one[1], 5000); spoil(near, 700);
    _Exit(s.size() + right.size() + near.size() + one.size() + same.size() + n + call() == 0);  // WRONG
}
"#;

/// The start of a container is there before anybody knows that something behind it is wrong. Once that
/// is known, nothing of it is shown again at this stop, whatever the user does, and whatever name it has.
/// The others stay.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_a_container_with_a_wrong_node_go_away_for_good() {
    let _quiet = quiet();
    let bare = Bare::of(WRONG);
    let mut watching = Watching::at(&bare, "", line_in(WRONG, "WRONG"));
    let first = watching.every_answer(|_| {});
    let keys = ["s", "right", "one", "near"].map(|name| named(&first, 0, name).key.clone());
    let [s, right, one, near] = &keys;
    let start = "{0, 3, 6, 9, ";
    for name in ["s", "same", "right"] {
        assert!(shown(&first, 0, name).starts_with(start), "{first:?}");
    }
    // Of a small one everything is looked at as soon as it is on the screen.
    watching.look_at(&[(near, 0, 5, 0)]);
    until("the end of what is wrong", SOON, || {
        let near = shown(&watching.values(), 0, "near");
        assert!(near == "unreadable" || near.starts_with(start), "{near}");
        (near == "unreadable").then_some(())
    });

    watching.look_at(&[(s, 0, 5, 7_000), (right, 0, 5, 7_000), (one, 0, 5, 7_000)]);
    let values = watching.every_answer(|values| {
        assert_eq!(shown(values, 0, "n"), "5");
        assert_eq!(shown(values, 0, "near"), "unreadable");
    });
    let row = |at: u64| (at..at + 21).map(|at| (3 * at).to_string());
    let (far, rows) = (row(7_000), shown(&values, 0, "one"));
    assert_eq!(
        shown(&values, 0, "right"),
        format!(
            "{{{}}}@7000 of 9000",
            far.clone().collect::<Vec<_>>().join(", ")
        )
    );
    let far = far.collect::<Vec<_>>().join(" ");
    let wanted = format!("[3@0,7000 0|9000:{far} / 1|? / 2|9000:{far}]");
    assert_eq!(rows, wanted);

    let check = |watching: &Watching, n: &str| {
        let values = watching.every_answer(|values| {
            for name in ["s", "same", "near"] {
                let value = shown(values, 0, name);
                assert!(
                    ["unreadable", "folded [None]"].contains(&&*value),
                    "{value}"
                );
            }
            let rows = shown(values, 0, "one");
            assert!(rows.contains(" / 1|? / 2|9000:0 3 6 "), "{rows}");
            assert!(shown(values, 0, "right").starts_with(start));
        });
        assert_eq!(shown(&values, 0, "n"), n);
        values
    };
    // Back to its start, folded and open again, and hidden and visible again.
    watching.look_at(&[(s, 0, 5, 0), (near, 0, 5, 0)]);
    check(&watching, "5");
    watching.view.folded = [s.clone()].into();
    watching.look_at(&[]);
    check(&watching, "5");
    watching.view.folded.clear();
    watching.view.is_visible = false;
    watching.look_at(&[]);
    watching.view.is_visible = true;
    watching.look_at(&[(s, 0, 5, 0), (near, 0, 5, 0)]);
    check(&watching, "5");
    // Other things changed in the memory: GDB looks at the same place first.
    let changed = |watching: &Watching, n: &str| {
        until("the new value", SOON, || {
            let Reading::Current(values) = watching.snapshot().reading else {
                return None;
            };
            (shown(&values, 0, "n") == n).then_some(())
        });
        check(watching, n);
    };
    watching.evaluate("n = 6");
    changed(&watching, "6");
    watching.evaluate("n = 6 + call()");
    changed(&watching, "7");
}

/// Variables one after the other in the same place. Every element tells the turn in which it was made,
/// and `quiet` the turn that it is now. Without exceptions the variables of a loop on one line count as
/// declared all the time.
const LEFT_OVER: &str = r#"#include <bits/stdc++.h>
using namespace std;
int turns = 0, sizes[] = {1000, 201, 600, 999};
long long sink;
void quiet(int now) noexcept {
    sink += now;  // LEFT_OVER
}
void put(set<int>& s, map<int, int>& m, multiset<int>& t, int n) noexcept {
    for (int k = 0; k < n; k++) { int it = turns * 10000 + k; s.insert(s.end(), it); m.emplace_hint(m.end(), it, it); t.insert(t.end(), it); }
}
void waste(int n) noexcept {
    multiset<int> z; for (int k = 0; k < n; k++) z.insert(-9);
    sink += z.size();
}
#define ONCE(n) { quiet(++turns); set<int> s; map<int, int> m; multiset<int> t; quiet(turns); put(s, m, t, n); quiet(turns); }
int call(int n) noexcept {
    ONCE(n)
    for (int r = 0; r < 2; r++) ONCE(n - r)
    quiet(++turns);
    set<int> s;
    map<int, int> m; multiset<int> t;
    quiet(turns);
    put(s, m, t, n);
    quiet(turns);
    return s.size();
}
int main() {
    for (int c = 0; c < 1000; c++) {
        int n = sizes[c % 4];
        for (int r = 0; r < 3; r++) ONCE(n)
        for (int r = 0; r < 3; r++) { waste(n * r); ONCE(n) waste(n); }
        sink += call(n) + call(n);
        if (c % 3 == 2) waste(n);
        for (int r = 0; r < 2; r++) {
            quiet(++turns);
            set<int> s;
            map<int, int> m; multiset<int> t;
            quiet(turns);
            put(s, m, t, n);
            quiet(turns);
        }
    }
}
"#;

/// Before its declaration a variable is what an earlier one left there, in the same loop or in the call
/// before. Nobody sees any element of that, also not for a moment.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_nodes_that_an_earlier_variable_left_are_not_shown() {
    let _quiet = quiet();
    let bare = Bare::of(LEFT_OVER);
    let mut watching = Watching::at(&bare, "", line_in(LEFT_OVER, "LEFT_OVER"));
    let (mut now, mut right, mut wrong, mut empty) = (1_i64, 0, 0, 0);
    for turn in 0..400 {
        let mut check = |values: &Values| {
            for function in &values.functions {
                let mut variables = function.variables.iter();
                if let Some(variable) = variables.find(|known| known.name == "now") {
                    now = text_of(variable).parse().unwrap();
                }
            }
            for function in &values.functions {
                let name = &function.name;
                for variable in &function.variables {
                    if !["s", "m", "t"].contains(&&*variable.name) {
                        continue;
                    }
                    match &variable.value {
                        Shown::Row {
                            length: 1..,
                            first: 0,
                            cells,
                            missing: None,
                            ..
                        } => {
                            for (at, cell) in (now * 10_000..).zip(cells) {
                                let value = cell.split_once(": ").map_or(&**cell, |(_, it)| it);
                                assert_eq!(value, at.to_string(), "{name} at {turn}: {variable:?}");
                            }
                            right += 1;
                        }
                        Shown::Row { length: 0, .. } => empty += 1,
                        Shown::Row {
                            missing: Some(Missing::Coming),
                            ..
                        } => {}
                        Shown::Unreadable => wrong += 1,
                        other => panic!("{name} at {turn}: {other:?}"),
                    }
                }
            }
        };
        let values = watching.every_answer(&mut check);
        // As the front end: what is there now is on the screen, and GDB looks at all of it.
        let variables = values.functions.iter().flat_map(|it| &it.variables);
        let seen = variables.map(|known| (known.key.clone(), (0, 1)));
        watching.view.seen = seen.collect();
        let view = watching.view.clone();
        watching.store.show(view, Instant::now());
        watching.every_answer(check);
        // Out of `quiet`, the program stops in the middle of a line.
        let is_in = watching.line() == i64::from(line_in(LEFT_OVER, "LEFT_OVER"));
        let command = if is_in && turn % 2 == 0 {
            "stepOut"
        } else {
            "continue"
        };
        assert!(watching.step(command));
    }
    eprintln!("{right} of their own turn, {empty} empty, {wrong} unreadable");
    assert!(right > 100 && empty > 50 && wrong > 50);
}

/// Functions that the editor calls, and one that a breakpoint calls.
const CALLED: &str = r#"#include <bits/stdc++.h>
using namespace std;
int slow(int ms) { this_thread::sleep_for(chrono::milliseconds(ms)); return ms; }
bool is_odd(int i) { return i % 2 == 1; }
int main() {
    set<int> s, near; for (int k = 0; k < 300000; k++) s.insert(s.end(), 3 * k); for (int k = 0; k < 300; k++) near.insert(3 * k);
    long long sum = 0;
    for (int i = 0; i < 1000; i++) {
        sum += i;  // CALLED
    }
    _Exit(sum == 0 && slow(0) && is_odd(0));
}
"#;

/// GDB can be at work for any time before it goes on with what is missing. It says so, and atc does not
/// give up. The function in the condition of a breakpoint is called while the program runs.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_are_coming_are_still_awaited_while_a_function_is_called() {
    let _quiet = quiet();
    let bare = Bare::of(CALLED);
    let line = line_in(CALLED, "CALLED");
    let mut watching = Watching::at(&bare, "", line);
    let s = named(&watching.values(), 0, "s").key.clone();
    watching.look_at(&[(&s, 0, 5, 299_900)]);
    let (_, values) = watching.first_answer(None);
    assert!(is_coming(&values));
    let (over, is_over) = mpsc::channel::<()>();
    let store = Arc::clone(&watching.store);
    std::thread::scope(|scope| {
        let looks = scope.spawn(move || {
            let (mut silent, mut signs, mut last) = (Duration::ZERO, 0, None);
            let pause = Duration::from_millis(10);
            while is_over.recv_timeout(pause) == Err(mpsc::RecvTimeoutError::Timeout) {
                let snapshot = store.snapshot().unwrap();
                assert!(matches!(snapshot.status, ValuesStatus::Stopped(_)));
                assert!(matches!(snapshot.reading, Reading::Current(_)));
                silent = silent.max(snapshot.heard_at.elapsed());
                signs += u32::from(last.replace(snapshot.heard_at) != Some(snapshot.heard_at));
            }
            (silent, signs)
        });
        let over = over;
        watching.evaluate("slow(12000)");
        drop(over);
        let (silent, signs) = looks.join().unwrap();
        eprintln!("heard {signs} times, and nothing for {silent:?} at most");
        assert!(
            silent < Duration::from_secs(3) && signs > 8,
            "{silent:?}, {signs}"
        );
    });
    watching.stopped.dap.event("stopped");
    let at_the_end = |values: &Values| numbers_of(&named(values, 0, "s").value).unwrap().1[0];
    let values = watching.every_answer(|_| {});
    assert_eq!(at_the_end(&values), 3 * 299_900);

    watching.set_breakpoints(&bare, json!([{"line": line, "condition": "is_odd(i)"}]));
    for turn in 0..6 {
        assert!(watching.step("continue"));
        let values = watching.every_answer(|values| {
            assert_eq!(shown(values, 0, "i"), (2 * turn + 1).to_string());
            assert!(shown(values, 0, "near").starts_with("{0, 3, 6, "));
        });
        assert_eq!(at_the_end(&values), 3 * 299_900);
    }
}

/// Without the thread that has GDB go on, what is missing never comes. Everything else does, and the
/// program steps, runs, and ends as ever.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_come_without_the_thread_that_has_gdb_go_on() {
    let _quiet = quiet();
    let bare = Bare::of(CALLED);
    for body in ["return", "raise OSError('no thread')"] {
        let start = "    def pace(self):\n";
        assert_eq!(VALUES.matches(start).count(), 1);
        let values = VALUES.replace(start, &format!("{start}        {body}\n"));
        let hook = adapter::gdb_launch_hook_with_values(VALUES_CORE, &values);
        let mut watching = Watching::with(&bare, &hook, "", line_in(CALLED, "CALLED"));
        let (_, values) = watching.first_answer(None);
        let s = named(&values, 0, "s").key.clone();
        watching.look_at(&[(&s, 0, 5, 299_900)]);
        for turn in 0..6 {
            let (_, values) = watching.first_answer(None);
            assert_eq!(shown(&values, 0, "i"), turn.to_string());
            assert!(shown(&values, 0, "s").ends_with(" Coming"), "{values:?}");
            assert!(watching.step(if turn % 2 == 0 { "continue" } else { "next" }) || turn > 0);
            if turn % 2 == 1 {
                // `next` goes to the head of the loop, and then to the same line again.
                watching.step("next");
            }
        }
        watching.set_breakpoints(&bare, json!([]));
        watching.look_at(&[]);
        while watching.step("continue") {}
        assert_eq!(watching.stopped.dap.event("exited")["body"]["exitCode"], 0);
    }
}

/// As with `-D_GLIBCXX_DEBUG`: these are other classes then, which nobody reads.
const CHECKED: &str = r#"#define _GLIBCXX_DEBUG
#include <bits/stdc++.h>
using namespace std;
int main() {
    int i = 7;
    set<int> a = {1}; multiset<int> b = {1}; map<int, int> c = {{1, 2}}; multimap<int, int> d = {{1, 2}};
    return a.size() + b.size() + c.size() + d.size() == i;  // CHECKED
}
"#;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_checked_nodes_are_unsupported() {
    let _quiet = quiet();
    let bare = Bare::of(CHECKED);
    let watching = Watching::at(&bare, "", line_in(CHECKED, "CHECKED"));
    assert_eq!(
        line_text(&watching.values().functions[0]),
        "main: i=7 a=unsupported b=unsupported c=unsupported d=unsupported"
    );
}
