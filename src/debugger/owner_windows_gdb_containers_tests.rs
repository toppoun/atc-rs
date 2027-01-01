//! The same for the containers that have their elements in another place, in another order, or with
//! another length in each type: arrays of C, `array`, `deque`, `queue`, `stack`, `priority_queue`,
//! and `bitset`. What they hold is mostly compared with a `vector` that the program fills in the
//! order of the screen, or with what the program says itself.

use super::*;
use crate::debugger::values::{Index, Marks};
use std::collections::BTreeSet;

/// Everything that an array tells of itself: `heap`, `bits`, and which direction begins with the top
/// of a stack.
fn marks(variable: &Variable) -> String {
    let Marks {
        is_heap,
        is_bits,
        has_stacked_rows,
        has_stacked_columns,
        has_keys,
    } = variable.marks;
    let marks = [
        (is_heap, " heap"),
        (is_bits, " bits"),
        (has_stacked_rows, " rows"),
        (has_stacked_columns, " columns"),
        (has_keys, " keys"),
    ];
    let marks = marks.iter().filter(|(is_there, _)| *is_there);
    marks.map(|(_, name)| *name).collect()
}

fn numbers(indices: &[u64]) -> Vec<Index> {
    indices.iter().copied().map(Index::Number).collect()
}

/// One value of every sort.
const CONTAINERS: &str = r##"#include <bits/stdc++.h>
using namespace std;
template <class T> using V = vector<T>;
struct Edge { int to; };
int all(int (&by)[3], int by_pointer[], char (&word)[4]) {
    return by[0] + by_pointer[0] + word[0];  // ARGUMENTS
}
int main() {
    int a[3] = {1, 2, 3}, dp[2][3] = {{1, 2, 3}, {4, 5, 6}}, cube[2][2][2] = {{{1, 2}, {3, 4}}, {{5, 6}, {7, 8}}};
    array<int, 3> b = {1, 2, 3}; array<array<int, 2>, 2> bb = {{{1, 2}, {3, 4}}}; const long long c[] = {1, 1ll << 40};
    char s[8] = "abc", t[2][4] = {"ab", {'\x01', '\xff', ' ', 'z'}}; array<char, 3> u = {'x', '\n', 'y'}; const char w[] = "a\"b";
    bool used[3] = {true, false, true}; string words[2] = {"ab", ""}; double d[2] = {.5, 1e9}; pair<int, char> p[1] = {{1, 'c'}};
    deque<int> dq = {4, 5}; dq.push_front(3); deque<bool> flags = {true, false}; deque<char> letters = {'(', '['}; deque<string> names = {"x", "yz"};
    queue<int> q; for (int i : {1, 3, 4, 5}) q.push(i); q.pop(); queue<pair<int, int>> pairs; pairs.push({1, 2}); queue<array<int, 3>> threes; threes.push({1, 2, 3}); threes.push({4, 5, 6});
    stack<int> st; for (int i : {3, 4, 5}) st.push(i); stack<char> open; open.push('('); open.push('['); stack<int, V<int>> sv; sv.push(1); sv.push(2); stack<bool, V<bool>> sb; sb.push(true); sb.push(false);
    priority_queue<int> pq; for (int i : {1, 8, 5, 9}) pq.push(i); priority_queue<int, V<int>, greater<int>> least; for (int i : {4, 2, 3}) least.push(i);
    priority_queue<pair<int, int>, V<pair<int, int>>, greater<>> edges; edges.push({5, 1}); edges.push({2, 7}); auto by = [&](int l, int r) { return l + a[0] < r + a[0]; }; priority_queue<int, V<int>, decltype(by)> own(by); own.push(6); own.push(7); priority_queue<int, deque<int>> pd; pd.push(1); pd.push(2);
    bitset<8> bits(0b00101101); V<bitset<4>> sets = {1, 8}; bitset<3> many[2] = {4, 3};
    V<priority_queue<int>> heaps(2); heaps[1].push(3); heaps[1].push(4); priority_queue<V<int>> heap_of; heap_of.push({1, 2}); heap_of.push({3}); V<stack<int>> stacks(2); stacks[1] = st; stack<V<int>> stack_of; stack_of.push({1}); stack_of.push({2, 3});
    pair<int, priority_queue<int>> with_heap = {1, pq}; pair<int, bitset<5>> with_bits = {1, 5}; pair<int, bitset<100>> with_many = {1, 5}; pair<int, stack<int>> with_stack = {1, st}; pair<int, array<char, 4>> with_word = {1, {'a', 'b'}}; pair<int, deque<int>> with_deque = {1, dq}; static pair<int, array<int, 300000>> with_large;
    array<int, 0> no_array; deque<int> no_deque; queue<int> no_queue; stack<int> no_stack; priority_queue<int> no_heap; bitset<0> no_bits; array<char, 0> no_word; int no_rows[0][3]; V<priority_queue<int>> no_heaps; deque<int> moved = {1}, taken = std::move(moved);
    int n = 2; int vla[n] = {7, 8}; int grid[n][3] = {{1, 2, 3}, {4, 5, 6}}; V<int> graph[n]; graph[1] = {9}; auto& same = vla; int none[n - 2];
    list<int> li; stack<int, list<int>> sl; queue<int, list<int>> ql; list<int> al[2]; V<list<int>> vl; pair<int, list<int>> in_pair; Edge es[2] = {}; deque<Edge> de; int* pointers[2] = {}; map<int, int> maps[2]; const char* texts[1] = {"a"};
    return all(a, a, *reinterpret_cast<char (*)[4]>(s)) + own.top() + none[0] + no_rows[0][0] + with_large.first == -1;  // CONTAINERS
}
"##;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_containers_have_the_order_of_the_screen() {
    let _quiet = quiet();
    let bare = Bare::of(CONTAINERS);
    let mut watching = Watching::at(&bare, "", line_in(CONTAINERS, "CONTAINERS"));
    let values = watching.values();
    let expected = [
        ("a", "{1, 2, 3}"),
        ("dp", "[2@0,0 0|3:1 2 3 / 1|3:4 5 6]"),
        (
            "cube",
            "[4@0,0 0.0|2:1 2 / 0.1|2:3 4 / 1.0|2:5 6 / 1.1|2:7 8]",
        ),
        ("b", "{1, 2, 3}"),
        ("bb", "[2@0,0 0|2:1 2 / 1|2:3 4]"),
        ("c", "{1, 1099511627776}"),
        // Everything behind the `\0` is there, and what cannot be drawn is a dot.
        ("s", "'abc·····'@0 of 8"),
        ("t", "#[2@0,0 0|4:ab·· / 1|4:·· z]"),
        ("u", "'x·y'@0 of 3"),
        ("w", "'a\"b·'@0 of 4"),
        ("used", "{1, 0, 1}"),
        ("words", "#[2@0,0 0|2:ab / 1|0:]"),
        ("d", "{0.5, 1e+09}"),
        ("p", "{(1, 'c')}"),
        ("dq", "{3, 4, 5}"),
        ("flags", "{1, 0}"),
        ("letters", "{'(', '['}"),
        ("names", "#[2@0,0 0|1:x / 1|2:yz]"),
        ("q", "{3, 4, 5}"),
        ("pairs", "{(1, 2)}"),
        ("threes", "[2@0,0 0|3:1 2 3 / 1|3:4 5 6]"),
        ("st", "{5, 4, 3} columns"),
        ("open", "{'[', '('} columns"),
        ("sv", "{2, 1} columns"),
        ("sb", "{0, 1} columns"),
        ("pq", "{9, 8, 5, 1} heap"),
        ("least", "{2, 4, 3} heap"),
        ("edges", "{(2, 7), (5, 1)} heap"),
        ("by", "unsupported"),
        ("own", "{7, 6} heap"),
        ("pd", "{2, 1} heap"),
        ("bits", "'00101101'@0 of 8 bits"),
        ("sets", "#[2@0,0 0|4:0001 / 1|4:1000] bits"),
        ("many", "#[2@0,0 0|3:100 / 1|3:011] bits"),
        ("heaps", "[2@0,0 0|0: / 1|2:4 3] heap"),
        ("heap_of", "[2@0,0 0|1:3 / 1|2:1 2] heap"),
        ("stacks", "[2@0,0 0|0: / 1|3:5 4 3] columns"),
        ("stack_of", "[2@0,0 0|2:2 3 / 1|1:1] rows"),
        ("with_heap", "(1, heap {9, 8, 5, 1})"),
        ("with_bits", "(1, 00101)"),
        (
            "with_many",
            "(1, …000000000000000000000000000000000000000000000000000101)",
        ),
        ("with_stack", "(1, {5, 4, 3})"),
        ("with_word", "(1, ab··)"),
        ("with_deque", "(1, {3, 4, 5})"),
        // A pair is read as a whole, so there is a limit for that.
        ("with_large", "over the limit"),
        ("no_array", "{}"),
        ("no_deque", "{}"),
        ("no_queue", "{}"),
        ("no_stack", "{} columns"),
        ("no_heap", "{} heap"),
        ("no_bits", "''@0 of 0 bits"),
        ("no_word", "''@0 of 0"),
        ("no_rows", "[0@0,0 ]"),
        ("no_heaps", "[0@0,0 ] heap"),
        ("moved", "{}"),
        ("taken", "{1}"),
        ("n", "2"),
        ("vla", "{7, 8}"),
        ("grid", "[2@0,0 0|3:1 2 3 / 1|3:4 5 6]"),
        ("graph", "[2@0,0 0|0: / 1|1:9]"),
        ("same", "{7, 8}"),
        ("none", "{}"),
        ("li", "unsupported"),
        ("sl", "unsupported"),
        ("ql", "unsupported"),
        ("al", "unsupported"),
        ("vl", "unsupported"),
        ("in_pair", "unsupported"),
        ("es", "unsupported"),
        ("de", "unsupported"),
        ("pointers", "unsupported"),
        ("maps", "[2@0,0 0|0: / 1|0:]"),
        ("texts", "unsupported"),
    ];
    let shown = (values.functions[0].variables.iter())
        .map(|known| (&*known.name, text_of(known) + &marks(known)));
    let shown: Vec<_> = shown.collect();
    let shown: Vec<_> = (shown.iter())
        .map(|(name, text)| (*name, text.as_str()))
        .collect();
    assert_eq!(shown, expected);

    // Folded, each has as many as `vector` would tell, and nothing says what it is.
    let all = (values.functions[0].variables.iter()).map(|known| known.key.clone());
    let all = all.collect();
    let values = watching.show(|view| view.folded = all);
    for (name, expected) in [
        ("a", "folded [Some(3)]"),
        ("dp", "folded [Some(2), Some(3)]"),
        ("cube", "folded [Some(2), None]"),
        ("s", "folded [Some(8)]"),
        ("t", "folded [Some(2), Some(4)]"),
        ("names", "folded [Some(2), None]"),
        ("st", "folded [Some(3)]"),
        ("pq", "folded [Some(4)]"),
        ("bits", "folded [Some(8)]"),
        ("sets", "folded [Some(2), Some(4)]"),
        ("stacks", "folded [Some(2), None]"),
        ("no_bits", "folded [Some(0)]"),
        ("grid", "folded [Some(2), Some(3)]"),
        ("with_heap", "(1, heap {9, 8, 5, 1})"),
    ] {
        let known = named(&values, 0, name);
        assert_eq!(text_of(known) + &marks(known), expected, "{name}");
    }
    drop(watching);

    // An array that the caller has is there. How long one is that came as a pointer nobody knows.
    let watching = Watching::at(&bare, "", line_in(CONTAINERS, "ARGUMENTS"));
    assert_eq!(
        line_text(&watching.values().functions[0]),
        "all: by={1, 2, 3} by_pointer=unsupported word='abc·'@0 of 4"
    );
}

/// Bitsets around every size of the words in them, and what `to_string` says of each.
const BITSETS: &str = r##"#include <bits/stdc++.h>
using namespace std;
template <int N> bitset<N> only(int at) { bitset<N> b; b[at] = 1; return b; }
template <int N> bitset<N> mixed(int seed) { mt19937 g(seed); bitset<N> b; for (int i = 0; i < N; ++i) b[i] = g() & 1; return b; }
#define SET(N) \
    bitset<N> low##N = only<N>(0), high##N = only<N>(N - 1), near##N = only<N>(N / 3), some##N = mixed<N>(N), all##N = ~bitset<N>(); \
    vector<string> LOW##N = {low##N.to_string()}, HIGH##N = {high##N.to_string()}, NEAR##N = {near##N.to_string()}, SOME##N = {some##N.to_string()}, ALL##N = {all##N.to_string()};
int main() {
    SET(1) SET(31) SET(32) SET(33) SET(63) SET(64) SET(65) SET(127) SET(128) SET(129) SET(1000)
    vector<bitset<100>> v; vector<string> V; for (int i = 0; i < 30; ++i) { v.push_back(mixed<100>(i)); V.push_back(v[i].to_string()); }
    bitset<77> w[12]; vector<string> W; for (int i = 0; i < 12; ++i) { w[i] = mixed<77>(i + 100); W.push_back(w[i].to_string()); }
    deque<bitset<300>> x; vector<string> X; for (int i = 0; i < 40; ++i) { x.push_front(mixed<300>(i)); X.insert(X.begin(), x[0].to_string()); }
    stack<bitset<33>> y; vector<string> Y; for (int i = 0; i < 40; ++i) { y.push(mixed<33>(i)); Y.insert(Y.begin(), y.top().to_string()); }
    return v.size() + W.size() + X.size() + Y.size() == 0;  // BITSETS
}
"##;

/// The bit 0 is at the right, whatever part of the bits is read. If nobody moved it that is the part
/// with the bit 0, also in the rows of a table: `atc` cannot tell that before it knows the type.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_bitsets_are_those_of_to_string() {
    let _quiet = quiet();
    let bare = Bare::of(BITSETS);
    let mut watching = Watching::at(&bare, "", line_in(BITSETS, "BITSETS"));
    let values = watching.values();
    // A name in capitals is what `to_string` says of the other one.
    let pairs: Vec<_> = (values.functions[0].variables.iter())
        .filter(|known| known.marks.is_bits)
        .map(|known| {
            let said = named(&values, 0, &known.name.to_uppercase());
            (known.name.clone(), known.key.clone(), said.key.clone())
        })
        .collect();
    assert_eq!(pairs.len(), 11 * 5 + 4);
    let whole = |shown: &Shown| -> Vec<String> {
        let Shown::Board(array) = shown else {
            panic!("{shown:?}");
        };
        let rows = array.rows.iter().map(|row| row.content.as_ref().unwrap());
        rows.map(|row| row.cells.clone()).collect()
    };
    // All that `to_string` says, a third of them at a time.
    let mut said = BTreeMap::new();
    for some in pairs.chunks(20) {
        let values = watching.show(|view| {
            view.size = ViewSize::of_area(1000);
            view.order = some.iter().map(|(_, _, said)| said.clone()).collect();
            view.parts = (view.order.iter())
                .map(|key| {
                    let rows = 40;
                    (key.clone(), ArrayPart { rows, ..part(0, 0) })
                })
                .collect();
        });
        for (name, ..) in some {
            let text = &named(&values, 0, &name.to_uppercase()).value;
            said.insert(name.clone(), whole(text));
        }
    }
    assert_eq!(said["low33"], [format!("{}1", "0".repeat(32))]);

    let columns = [0, 1, 30, 31, 32, 33, 64, 127, 500, 940, u64::MAX];
    for width in [1, 13, 60, 200] {
        for column in [None].into_iter().chain(columns.map(Some)) {
            let row = column.unwrap_or(3) % 7;
            let values = watching.show(|view| {
                view.size = ViewSize::of_area(width);
                view.order.clear();
                view.parts = (pairs.iter())
                    .map(|(_, key, _)| {
                        let part = ArrayPart {
                            row,
                            rows: 10,
                            column,
                        };
                        (key.clone(), part)
                    })
                    .collect();
            });
            for (name, ..) in &pairs {
                let said = &said[name];
                let length = said[0].len();
                let most = usize::from(width).min(length);
                let first = column.map_or(length, |column| column.min(1000) as usize);
                let first = first.min(length - most);
                let from = row.min((said.len() as u64).saturating_sub(10));
                let context = format!("{name} from {column:?} with {width}");
                let value = &named(&values, 0, name).value;
                let read = if let Shown::Line {
                    length: all,
                    first: start,
                    text,
                } = value
                {
                    assert_eq!((*all, *start), (length as u64, first as u64), "{context}");
                    vec![text.clone()]
                } else {
                    let Shown::Board(array) = value else {
                        panic!("{context}: {value:?}");
                    };
                    let shape = (array.total, array.first, array.longest, array.column);
                    let wanted = (said.len() as u64, from, length as u64, first as u64);
                    assert_eq!(shape, wanted, "{context}");
                    whole(value)
                };
                let said = said[from as usize..].iter().take(10);
                let said: Vec<_> = said.map(|bits| &bits[first..first + most]).collect();
                assert_eq!(read, said, "{context}");
            }
        }
    }
}

/// `v` and a number is a `vector`, and every other letter with this number holds the same in the same
/// order of the screen. `dq` and the others fill a container so that it begins anywhere.
const NESTED: &str = r##"#include <bits/stdc++.h>
using namespace std;
template <class T> using V = vector<T>;
template <class T> using D = deque<T>;
using P = pair<int, int>;
mt19937 rng(7);
int r(int n) { return rng() % n; }
template <class Q, class T> Q dq(const V<T>& v) { Q q; size_t k = v.size() / 3; for (size_t i = k; i < v.size(); ++i) q.push_back(v[i]); for (size_t i = k; i-- > 0;) q.push_front(v[i]); return q; }
template <class T> stack<T> st(const V<T>& v) { stack<T> s; for (size_t i = v.size(); i-- > 0;) s.push(v[i]); return s; }
template <class T> stack<T, V<T>> sv(const V<T>& v) { stack<T, V<T>> s; for (size_t i = v.size(); i-- > 0;) s.push(v[i]); return s; }
template <class T> queue<T> qu(const V<T>& v) { queue<T> q; for (int i = 0; i < 700; ++i) { q.push(T()); q.pop(); } for (auto& x : v) q.push(x); return q; }
template <class A, class B> void fill_in(const V<A>& v, B& to) { copy(v.begin(), v.end(), begin(to)); }
V<int> ints(int n) { V<int> v(n); for (auto& x : v) x = r(1000) - 300; return v; }
V<V<int>> jag(int n, int m) { V<V<int>> v(n); for (auto& x : v) x = ints(r(m)); return v; }
V<V<int>> rect(int n, int m) { V<V<int>> v(n); for (auto& x : v) x = ints(m); return v; }
string word(int n) { string s; for (int i = 0; i < n; ++i) s += (char)(r(100) + 28); return s; }
int main() {
    auto v1 = ints(1000); auto a1 = dq<D<int>>(v1); auto b1 = qu(v1); auto c1 = st(v1); auto d1 = sv(v1); static int e1[1000]; fill_in(v1, e1); static array<int, 1000> f1; fill_in(v1, f1);
    V<bool> v2(300); for (int i = 0; i < 300; ++i) v2[i] = r(2); bool a2[300]; fill_in(v2, a2); D<bool> b2(v2.begin(), v2.end()); stack<bool, V<bool>> c2; stack<bool> d2; for (int i = 300; i--;) c2.push(v2[i]), d2.push(v2[i]);
    V<string> v3; for (int i = 0; i < 40; ++i) v3.push_back(word(r(30))); auto a3 = dq<D<string>>(v3); auto b3 = qu(v3); auto c3 = st(v3); string d3[40]; fill_in(v3, d3); array<string, 40> e3; fill_in(v3, e3);
    V<P> v4; for (int i = 0; i < 100; ++i) v4.push_back({r(100), r(100000)}); auto a4 = dq<D<P>>(v4); auto b4 = qu(v4); auto c4 = st(v4); P d4[100]; fill_in(v4, d4);
    V<char> v5; for (char c : word(80)) v5.push_back(c); auto a5 = dq<D<char>>(v5); auto b5 = qu(v5); auto c5 = st(v5);
    auto v6 = jag(60, 30); auto a6 = dq<D<V<int>>>(v6); V<D<int>> b6; V<stack<int>> c6; D<queue<int>> d6; for (auto& x : v6) b6.push_back(dq<D<int>>(x)), c6.push_back(st(x)), d6.push_back(qu(x)); V<int> e6[60]; fill_in(v6, e6); auto f6 = st(v6); stack<stack<int, V<int>>> g6; for (int i = 60; i--;) g6.push(sv(v6[i])); auto h6 = qu(v6);
    auto v7 = rect(50, 70); int a7[50][70]; for (int i = 0; i < 50; ++i) fill_in(v7[i], a7[i]); auto b7 = bit_cast<array<array<int, 70>, 50>>(a7); V<array<int, 70>> c7(b7.begin(), b7.end()); D<array<int, 70>> d7(b7.begin(), b7.end()); stack<array<int, 70>> e7; for (int i = 50; i--;) e7.push(b7[i]); int n = 50; int f7[n][70]; memcpy(f7, a7, sizeof a7);
    V<V<char>> v8(20, V<char>(45)); for (auto& x : v8) for (char& c : x) c = r(256); char a8[20][45]; for (int i = 0; i < 20; ++i) fill_in(v8[i], a8[i]); V<D<char>> b8; V<stack<char>> c8; for (auto& x : v8) b8.push_back(dq<D<char>>(x)), c8.push_back(st(x)); V<array<char, 45>> d8(20); for (int i = 0; i < 20; ++i) fill_in(v8[i], d8[i]);
    V<V<bool>> v9(9, V<bool>(77)); for (auto& x : v9) for (int j = 0; j < 77; ++j) x[j] = r(2); bool a9[9][77]; for (int i = 0; i < 9; ++i) fill_in(v9[i], a9[i]); D<V<bool>> b9(v9.begin(), v9.end()); V<D<bool>> c9; for (auto& x : v9) c9.push_back(D<bool>(x.begin(), x.end()));
    V<V<V<int>>> v10; for (int i = 0; i < 30; ++i) v10.push_back(jag(r(9), 12)); V<D<V<int>>> a10; V<stack<V<int>>> b10; V<D<D<int>>> c10; for (auto& x : v10) { a10.push_back(dq<D<V<int>>>(x)); b10.push_back(st(x)); D<D<int>> d; for (auto& y : x) d.push_back(dq<D<int>>(y)); c10.push_back(d); } auto d10 = dq<D<V<V<int>>>>(v10); V<V<int>> e10[30]; fill_in(v10, e10); auto f10 = st(v10);
    V<V<V<int>>> v11; for (int i = 0; i < 6; ++i) v11.push_back(rect(7, 8)); int a11[6][7][8]; for (int i = 0; i < 6; ++i) for (int j = 0; j < 7; ++j) fill_in(v11[i][j], a11[i][j]); auto b11 = bit_cast<array<array<array<int, 8>, 7>, 6>>(a11); D<array<array<int, 8>, 7>> c11(b11.begin(), b11.end()); stack<array<array<int, 8>, 7>> d11; for (int i = 6; i--;) d11.push(b11[i]); V<int> e11[6][7]; for (int i = 0; i < 6; ++i) fill_in(v11[i], e11[i]); V<D<array<int, 8>>> f11; for (auto& x : b11) f11.push_back(D<array<int, 8>>(x.begin(), x.end())); V<array<V<int>, 7>> g11(6); for (int i = 0; i < 6; ++i) fill_in(v11[i], g11[i]);
    V<V<V<V<int>>>> v12(5); for (auto& x : v12) { x.resize(r(4)); for (auto& y : x) y = rect(6, 3); } V<V<V<int>>> a12[5]; fill_in(v12, a12); D<D<array<V<int>, 6>>> b12; V<V<array<array<int, 3>, 6>>> c12; for (auto& x : v12) { D<array<V<int>, 6>> d; V<array<array<int, 3>, 6>> e; for (auto& y : x) { array<V<int>, 6> f; fill_in(y, f); d.push_back(f); array<array<int, 3>, 6> g; for (int i = 0; i < 6; ++i) fill_in(y[i], g[i]); e.push_back(g); } b12.push_back(d); c12.push_back(e); }
    V<V<string>> v13(4); for (auto& x : v13) for (int i = 0; i < 6; ++i) x.push_back(word(3)); string a13[4][6]; for (int i = 0; i < 4; ++i) fill_in(v13[i], a13[i]); D<queue<string>> b13; for (auto& x : v13) b13.push_back(qu(x));
    V<pair<int, V<int>>> v14; V<pair<int, array<int, 3>>> a14; D<pair<int, D<int>>> b14; V<pair<int, stack<int>>> c14; for (int i = 0; i < 9; ++i) { auto x = ints(3); v14.push_back({i, x}); a14.push_back({i, {x[0], x[1], x[2]}}); b14.push_back({i, dq<D<int>>(x)}); c14.push_back({i, st(x)}); }
    return v1.size() + v14.size() == 0;  // NESTED
}
"##;

/// Whatever holds the elements, they are there as those of a `vector` would be: for every part that is
/// asked for, and folded.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_nested_containers_are_those_of_vectors() {
    let _quiet = quiet();
    let bare = Bare::of(NESTED);
    let mut watching = Watching::at(&bare, "", line_in(NESTED, "NESTED"));
    let values = watching.values();
    let all: Vec<_> = (values.functions[0].variables.iter())
        .filter_map(|known| Some((&known.name, known.name[1..].parse::<u32>().ok()?, known)))
        .map(|(name, number, known)| (name.clone(), format!("v{number}"), known.key.clone()))
        .collect();
    assert!(all.len() > 60, "{}", all.len());
    let mut turn = 0;
    for width in [20, 100, 400] {
        for row in [0, 1, 7, 33, 1000] {
            for column in [None, Some(0), Some(5), Some(90), Some(990)] {
                turn += 1;
                let rows = [1, 5, 12][turn % 3];
                // A part at a time, as all of them together are more than one reading gives.
                for some in 0..3 {
                    let is_asked = |vector: &str| vector[1..].parse::<usize>().unwrap() % 3 == some;
                    let is_folded = turn % 7 == 0;
                    let values = watching.show(|view| {
                        view.size = ViewSize::of_area(width);
                        view.order = (all.iter())
                            .filter(|(_, vector, _)| is_asked(vector))
                            .map(|(.., key)| key.clone())
                            .collect();
                        view.folded = if is_folded {
                            view.order.iter().cloned().collect()
                        } else {
                            Default::default()
                        };
                        let part = ArrayPart { row, rows, column };
                        let parts = view.order.iter().map(|key| (key.clone(), part));
                        view.parts = parts.collect();
                    });
                    for (name, vector, _) in all.iter().filter(|(_, vector, _)| is_asked(vector)) {
                        let value = &named(&values, 0, name).value;
                        assert_ne!(value, &Shown::LimitExceeded, "{name}");
                        // The vector with rows of any length has its own numbers for all of them.
                        let wanted = &named(&values, 0, vector).value;
                        let context = format!("{name}: {rows} from {row}, {column:?}, {width}");
                        assert_eq!(value, wanted, "{context}");
                    }
                }
            }
        }
    }
}

/// Arrays with another number of rows in each one, where every row has the number of its array.
const UNEVEN: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    int n = 6000;
    vector<vector<vector<int>>> v(n); vector<deque<vector<int>>> d(n); deque<deque<deque<int>>> e(n);
    for (int i = 0; i < n; ++i) for (int j = 0; j < i * i % 7 % 3; ++j) v[i].push_back({i}), d[i].push_front({i}), e[i].push_back({i});
    deque<array<vector<int>, 2>> f; for (int i = 0; i < 3000; ++i) f.push_front({vector<int>{2999 - i}, vector<int>(i == 7 ? 9 : 1, 2999 - i)});
    return v.size() + e.size() + f.size() == 0;  // UNEVEN
}
"#;

/// Any row is found, also far behind arrays that have none.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_uneven_arrays_are_found_everywhere() {
    let _quiet = quiet();
    let bare = Bare::of(UNEVEN);
    let mut watching = Watching::at(&bare, "", line_in(UNEVEN, "UNEVEN"));
    let rows: Vec<[u64; 2]> = (0..6000)
        .flat_map(|array| (0..array * array % 7 % 3).map(move |row| [array, row]))
        .collect();
    let total = rows.len() as u64;
    let values = watching.values();
    let keys = ["v", "d", "e", "f"].map(|name| named(&values, 0, name).key.clone());
    let places = (0..total).step_by(41).chain([15, 16, 17, 79, 80, 81]);
    for first in places.chain([total - 10, total - 1, u64::MAX]) {
        let values = watching.show(|view| {
            view.parts = (keys.iter())
                .map(|key| (key.clone(), part(first, 0)))
                .collect();
        });
        let table = |name: &str| {
            let Shown::Table { array, .. } = &named(&values, 0, name).value else {
                panic!("{name} from {first}: {values:?}");
            };
            let rows = (array.rows.iter()).map(|row| {
                (
                    row.indices.clone(),
                    row.content.as_ref().unwrap().cells.clone(),
                )
            });
            (array.first, array.longest, rows.collect::<Vec<_>>())
        };
        let start = first.min(total - 10);
        let wanted = &rows[start as usize..start as usize + 10];
        let wanted: Vec<_> = (wanted.iter())
            .map(|at| (at.map(Index::Number).to_vec(), vec![at[0].to_string()]))
            .collect();
        for name in ["v", "d", "e"] {
            assert_eq!(
                table(name),
                (start, 1, wanted.clone()),
                "{name} from {first}"
            );
        }
        // The longest row is the same from everywhere.
        let start = first.min(6000 - 10);
        let wanted = (start..start + 10)
            .map(|row| (vec![row / 2, row % 2], vec![(row / 2).to_string()]))
            .map(|(at, cells)| {
                let length = if at == [2992, 1] { 9 } else { 1 };
                (numbers(&at), vec![cells[0].clone(); length])
            });
        assert_eq!(table("f"), (start, 9, wanted.collect()), "from {first}");
    }
}

const FAR: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    static queue<array<int, 2>> q[100005]; vector<int> v = {1, 2}; int n = 0;
    for (int i = 0; i < 100005; ++i) for (int j = 0; j < i % 3; ++j) q[i].push({i, j});
    ++n;  // FAR
    ++n;
    return n + v[0] + q[1].size() == 0;
}
"#;

/// The way to a row can be too long for one reading. It is so at every stop, and the first rows are
/// there again as soon as they are asked for. Nothing else is missing meanwhile.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_are_too_far_away_leave_the_first_ones_readable() {
    let _quiet = quiet();
    let bare = Bare::of(FAR);
    let mut watching = Watching::at(&bare, "", line_in(FAR, "FAR"));
    let key = named(&watching.values(), 0, "q").key.clone();
    let assert_there = |values: &Values, start: &str, n: &str| {
        let q = shown(values, 0, "q");
        assert!(q.starts_with(start), "{q}");
        assert_eq!(
            (shown(values, 0, "v"), shown(values, 0, "n")),
            ("{1, 2}".into(), n.into())
        );
    };
    let beginning = "[100005@0,0 1.0|2:1 0";
    assert_there(&watching.values(), beginning, "0");
    let far = ArrayPart {
        row: 90_000,
        ..part(0, 0)
    };
    for _ in 0..3 {
        let values = watching.show(|view| view.parts = [(key.clone(), far)].into());
        assert_there(&values, "over the limit", "0");
        let values = watching.show(|view| view.parts.clear());
        assert_there(&values, beginning, "0");
    }
    watching.show(|view| view.parts = [(key.clone(), far)].into());
    assert!(watching.step("next"));
    assert_there(&watching.values(), "over the limit", "1");
    let values = watching.show(|view| view.parts.clear());
    assert_there(&values, beginning, "1");
}

/// Every line changes one container, and in the same line a `vector` that has what should be there.
/// The deques go on from one piece of their memory to the next one in both directions.
const TURNS: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    deque<int> d; queue<int> q; stack<int> s; priority_queue<int> p; deque<array<int, 100>> l;
    vector<int> vd, vq, vs, vp; vector<array<int, 100>> vl;
    for (int i = 0; i < 120; ++i) { q.push(i); vq.push_back(i); s.push(i); vs.insert(vs.begin(), i); }
    for (int i = 0; i < 40; ++i) {
        for (int k = 0; k < 9; ++k) { d.push_back(i * 9 + k); vd.push_back(i * 9 + k); }  // FIRST
        for (int k = 0; k < 7; ++k) { d.push_front(-i * 7 - k); vd.insert(vd.begin(), -i * 7 - k); }
        d.pop_back(); vd.pop_back();
        d.pop_front(); vd.erase(vd.begin());
        q.push(i); vq.push_back(i);
        q.pop(); vq.erase(vq.begin());
        s.push(i); vs.insert(vs.begin(), i);
        s.push(-i); vs.insert(vs.begin(), -i);
        s.pop(); vs.erase(vs.begin());
        p.push(i * 37 % 101); vp.push_back(i * 37 % 101); push_heap(vp.begin(), vp.end());
        if (i % 4 == 3) { p.pop(); pop_heap(vp.begin(), vp.end()); vp.pop_back(); }
        l.push_front({i}); vl.insert(vl.begin(), {i});
        int first = q.front(), top = s.top(), best = p.empty() ? -1 : p.top();
        if (first + top + best == 1 << 30) break;
    }
    return d.size() + vl.size() == 0;  // LAST
}
"#;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_containers_follow_every_push_and_pop() {
    let _quiet = quiet();
    let bare = Bare::of(TURNS);
    let mut watching = Watching::at(&bare, "", line_in(TURNS, "FIRST"));
    let first_line = i64::from(line_in(TURNS, "FIRST"));
    let mut last = watching.values();
    let key = |name: &str| named(&last, 0, name).key.clone();
    let pairs = ["d", "q", "s", "p", "l"].map(|name| (name, format!("v{name}")));
    let mut keys = Vec::new();
    for (name, vector) in &pairs {
        keys.extend([key(name), key(vector)]);
    }
    let (mut stops, mut said_by_itself) = (0, 0);
    while watching.line() != i64::from(line_in(TURNS, "LAST")) {
        let values = Arc::clone(&last);
        for (name, vector) in &pairs {
            let (value, wanted) = (named(&values, 0, name), named(&values, 0, vector));
            let context = format!("{name} at stop {stops} on line {}", watching.line());
            assert_eq!(value.value, wanted.value, "{context}");
        }
        // What the program itself says of the left end.
        if watching.line() == first_line + 13 {
            for (name, left) in [("q", "first"), ("s", "top"), ("p", "best")] {
                let Shown::Row { first, cells, .. } = &named(&values, 0, name).value else {
                    panic!("{values:?}");
                };
                let said = shown(&values, 0, left);
                if *first == 0 {
                    assert_eq!(cells.first(), Some(&said).filter(|it| *it != "-1"));
                    said_by_itself += 1;
                }
            }
        }
        stops += 1;
        // Another part each time: the right end of a long one is in the last piece.
        watching.view.parts = (keys.iter())
            .map(|key| (key.clone(), part(0, [0, 40, 100, 1000][stops % 4])))
            .collect();
        let view = watching.view.clone();
        watching.store.show(view, Instant::now());
        assert!(watching.step("next"));
        last = watching.next_values(&last);
    }
    assert!(
        stops > 500 && said_by_itself > 30,
        "{stops}, {said_by_itself}"
    );
}

/// Variables with the same key and other types or lengths, one behind the other in one run.
const OTHERS: &str = r#"#include <bits/stdc++.h>
using namespace std;
template <class T> int of(T x) {
    T a = x;
    return sizeof(a);  // OF
}
int sized(int n) {
    int a[n], b[2][n];
    for (int i = 0; i < n; ++i) a[i] = b[0][i] = 10 * n + i, b[1][i] = -i;
    return a[0] + b[1][0];  // SIZED
}
int down(int d) {
    int a[d]; fill_n(a, d, d);
    return d == 1 ? a[0] : down(d - 1) + a[0];  // DOWN
}
int main() {
    int s = 0;
    for (int k = 0; k < 4; ++k) {
        if (k % 2) {
            deque<int> a = {1, 2, 3}; vector<int> b = {4, 5, k}; int c = k; char d[4] = "xyz";
            s += a[0] + b[0] + c + d[0];  // ONE
        } else {
            stack<int> a({1, 2, 3}); string b = "xy"; vector<bool> c = {true}; vector<vector<int>> d = {{k}, {}};
            s += a.top() + b[0] + c[0] + d.size();  // OTHER
        }
    }
    s += of<int>(7) + of<string>("t") + of(bitset<5>(6)) + of(vector<int>{1, 2}) + of(stack<int>({1, 2})) + of<int>(8);
    for (int n : {1, 3, 5, 4, 2, 0, 3}) s += sized(n);
    s += down(3);
    s += down(2);
    return s == 0;
}
"#;

/// A variable has its own type, length, and place, whatever else had its key before: in the other
/// half of an `if`, for other arguments of a template, and in another call.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_with_the_same_key_have_the_type_of_their_own() {
    let _quiet = quiet();
    let bare = Bare::of(OTHERS);
    let marked = ["ONE", "OTHER", "OF", "SIZED", "DOWN"];
    let lines = marked.map(|name| line_in(OTHERS, name));
    let mut watching = Watching::at(&bare, "", lines[1]);
    let all = lines.map(|line| json!({"line": line}));
    let set = json!({"source": {"path": bare.root.join("A.cpp")}, "breakpoints": all});
    watching.stopped.dap.request("setBreakpoints", set);
    let expected = "\
OTHER main: s=0 k=0 a={3, 2, 1} columns b=\"xy\" c={1} d=[2@0,0 0|1:0 / 1|0:]
ONE main: s=126 k=1 a={1, 2, 3} b={4, 5, 1} c=1 d='xyz·'@0 of 4
OTHER main: s=252 k=2 a={3, 2, 1} columns b=\"xy\" c={1} d=[2@0,0 0|1:2 / 1|0:]
ONE main: s=378 k=3 a={1, 2, 3} b={4, 5, 3} c=3 d='xyz·'@0 of 4
OF of<int>: x=7 a=7
OF of<std::string>: x=\"t\" a=\"t\"
OF of<std::bitset<5> >: x='00110'@0 of 5 bits a='00110'@0 of 5 bits
OF of<std::vector<int> >: x={1, 2} a={1, 2}
OF of<std::stack<int> >: x={2, 1} columns a={2, 1} columns
OF of<int>: x=8 a=8
SIZED sized: n=1 a={10} b=[2@0,0 0|1:10 / 1|1:0]
SIZED sized: n=3 a={30, 31, 32} b=[2@0,0 0|3:30 31 32 / 1|3:0 -1 -2]
SIZED sized: n=5 a={50, 51, 52, 53, 54} b=[2@0,0 0|5:50 51 52 53 54 / 1|5:0 -1 -2 -3 -4]
SIZED sized: n=4 a={40, 41, 42, 43} b=[2@0,0 0|4:40 41 42 43 / 1|4:0 -1 -2 -3]
SIZED sized: n=2 a={20, 21} b=[2@0,0 0|2:20 21 / 1|2:0 -1]
SIZED sized: n=0 a={} b=[2@0,0 0|0: / 1|0:]
SIZED sized: n=3 a={30, 31, 32} b=[2@0,0 0|3:30 31 32 / 1|3:0 -1 -2]
DOWN down: d=3 a={3, 3, 3}
DOWN down: d=2 a={2, 2}
DOWN down: d=1 a={1}
DOWN down: d=2 a={2, 2}
DOWN down: d=1 a={1}
";
    let mut told = String::new();
    let mut keys = BTreeMap::<_, BTreeSet<_>>::new();
    let mut last = watching.values();
    loop {
        let line = watching.line();
        let place = lines.iter().position(|it| i64::from(*it) == line).unwrap();
        let function = &last.functions[0];
        // Without its parameters, and the arguments of a template as the source has them.
        let name = match function.name.split_once("std::__cxx11::basic_string") {
            Some(_) => "of<std::string>".to_owned(),
            None => {
                let name = function.name.split('(').next().unwrap();
                name.replace("5ull", "5")
                    .replace(", std::allocator<int> ", "")
                    .replace(", std::deque<int, std::allocator<int> > ", "")
                    .replace(", std::deque<int> ", "")
            }
        };
        let variables = function.variables.iter();
        let variables =
            variables.map(|known| format!("{}={}{}", known.name, text_of(known), marks(known)));
        let variables = variables.collect::<Vec<_>>().join(" ");
        writeln!(told, "{} {name}: {variables}", marked[place]).unwrap();
        if place < 2 {
            for known in &function.variables {
                let blocks = keys.entry(known.key.clone()).or_default();
                blocks.insert(known.block.clone());
            }
        }
        if !watching.step("continue") {
            break;
        }
        last = watching.next_values(&last);
    }
    assert_eq!(told, expected);
    // Without this the test says nothing: they do have the same keys, in two blocks.
    let shared = keys.values().filter(|blocks| blocks.len() == 2);
    assert_eq!(shared.count(), 4);
}

/// Memory that was used before, with containers on it whose declaration goes on over several lines.
const UNMADE: &str = r#"#include <bits/stdc++.h>
using namespace std;
__attribute__((noinline)) int fill(int k) {
    volatile unsigned long long junk[1200];
    for (int i = 0; i < 1200; ++i) junk[i] = k == 0 ? 0x10000ull * i : k == 1 ? (unsigned long long)&junk[i & ~7] + 24 * (i % 5) : k == 2 ? 0x7ff000000000ull + i * 4096 : k == 3 ? (unsigned long long)&junk[0] : ~0ull;
    return (int)junk[7];
}
int one(int v) { return v; }
__attribute__((noinline)) int made(int k) {
    int r = k, n = k + 1;
    deque<int> d(
        one(2),
        k
    );
    deque<vector<deque<int>>> e(
        one(1),
        vector<deque<int>>(one(2), deque<int>(1, k))
    );
    stack<int> s(
        deque<int>(one(2), 5)
    );
    priority_queue<int> p(
        less<int>(),
        vector<int>(one(3), k)
    );
    int a[
        one(n)
    ];
    fill_n(a, n, k);
    int raw[2]; bitset<40> b;
    deque<string> t(
        one(1),
        string(2, 'y')
    );
    raw[0] = raw[1] = k; b[k] = true;
    r += d.size() + e.size() + s.size() + p.size() + a[0] + t.size();  // MADE
    return r;
}
// Memory that holds `words`, taken for a T whose constructor did not run. Each `id` has its own.
template <class T, int id> T &early(initializer_list<uintptr_t> words) {
    alignas(T) static uintptr_t memory[(sizeof(T) + 7) / 8];
    copy(words.begin(), words.end(), memory);
    return reinterpret_cast<T &>(memory);
}
using D = deque<int>;
__attribute__((noinline)) int torn() {
    static uintptr_t words[1200];
    for (int i = 0; i < 1200; ++i) words[i] = i % 3 ? 8 * i : 1;
    uintptr_t at = (uintptr_t)words, map = (uintptr_t)(words + 1000), nowhere = 1ull << 40, most = 1ull << 32;
    words[1003] = at; words[1004] = at + 512; words[1005] = at + 1024;
    D &fine = early<D, 0>({map, 8, at + 8, at, at + 512, map + 24, at + 1032, at + 1024, at + 1536, map + 40});
    D &swapped = early<D, 1>({map, 8, at + 1032, at + 1024, at + 1536, map + 40, at + 8, at, at + 512, map + 24});
    D &small = early<D, 2>({map, 8, at + 8, at, at + 256, map + 24, at + 1032, at + 1024, at + 1280, map + 40});
    D &uneven = early<D, 3>({map, 8, at + 7, at, at + 512, map + 24, at + 1032, at + 1024, at + 1536, map + 40});
    D &outside = early<D, 4>({map, 5, at + 8, at, at + 512, map + 24, at + 1032, at + 1024, at + 1536, map + 40});
    D &backward = early<D, 5>({map, 8, at + 40, at, at + 512, map + 24, at + 8, at, at + 512, map + 24});
    D &endless = early<D, 6>({map, most, at + 8, at, at + 512, map, at + 1032, at + 1024, at + 1536, map + 8 * (most - 1)});
    D &other = early<D, 7>({map, 8, at + 8, at, at + 512, map + 24, at + 2056, at + 2048, at + 2560, map + 40});
    D &missing = early<D, 8>({nowhere, 8, nowhere + 8, nowhere, nowhere + 512, nowhere + 24, nowhere + 8, nowhere, nowhere + 512, nowhere + 40});
    D &ones = early<D, 9>({~0ull, ~0ull, ~0ull, ~0ull, ~0ull, ~0ull, ~0ull, ~0ull, ~0ull, ~0ull}), &zeros = early<D, 10>({0});
    stack<int> &top = early<stack<int>, 11>({map, 8, at + 40, at, at + 512, map + 24, at + 8, at, at + 512, map + 24});
    deque<D> &rows = early<deque<D>, 12>({map, 8, at, at, at + 480, map + 24, at + 80, at, at + 480, map + 24});
    vector<D> &grid = early<vector<D>, 13>({at, at + 4800, at + 4800}); vector<vector<D>> &cube = early<vector<vector<D>>, 14>({at, at + 4800, at + 4800});
    priority_queue<int> &heap = early<priority_queue<int>, 15>({at + 8, at, at});
    pair<int, D> &both = early<pair<int, D>, 16>({5, map, 8, at + 7, at, at + 512, map + 24});
    int s = (&fine != &swapped) + (&small != &uneven) + (&outside != &backward) + (&endless != &other) + (&missing != &ones) + (&zeros != &fine);
    return s + top.empty() + (&rows != nullptr) + grid.empty() + cube.empty() + (&heap != nullptr) + both.first;  // TORN
}
int main() {
    int s = torn();
    for (int k = 0; k < 5; ++k) {
        s += fill(k);  // FILL
        s += made(k);
    }
    return s == 1;
}
"#;

/// Whatever the memory has before a container is made there, every stop has an answer soon, and the
/// value is right once the declaration is over.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_containers_that_are_not_made_yet_do_no_harm() {
    let _quiet = quiet();
    let bare = Bare::of(UNMADE);
    let mut watching = Watching::at(&bare, "", line_in(UNMADE, "FILL"));
    let mut last = watching.values();
    let mut made = 0;
    loop {
        // Into `made`, but not into `fill` or the library.
        let line = watching.line();
        let is_call = line == i64::from(line_in(UNMADE, "FILL")) + 1;
        if !watching.step(if is_call { "stepIn" } else { "next" }) {
            break;
        }
        last = watching.next_values(&last);
        if last.functions.is_empty() || watching.line() != i64::from(line_in(UNMADE, "MADE")) {
            continue;
        }
        let (k, n) = (made, made + 1);
        let bits = format!("{}1{}", "0".repeat(39 - k), "0".repeat(k));
        let a = vec![k.to_string(); n].join(", ");
        assert_eq!(
            line_text(&last.functions[0]),
            format!(
                "made: k={k} r={k} n={n} d={{{k}, {k}}} e=[2@0,0 0.0|1:{k} / 0.1|1:{k}] s={{5, 5}} \
                 p={{{k}, {k}, {k}}} a={{{a}}} raw={{{k}, {k}}} b='{bits}'@0 of 40 t=#[1@0,0 0|2:yy]"
            )
        );
        made += 1;
    }
    assert_eq!(made, 5);
    drop(watching);

    // What was never made, and one that is as it should be.
    let mut watching = Watching::at(&bare, "", line_in(UNMADE, "TORN"));
    let values = watching.values();
    let fine = shown(&values, 0, "fine");
    assert!(fine.ends_with("@0 of 256"), "{fine}");
    assert_eq!(shown(&values, 0, "zeros"), "{}");
    let unreadable = [
        "swapped", "small", "uneven", "outside", "backward", "endless", "missing", "ones", "top",
        "cube", "heap", "both",
    ];
    for name in unreadable {
        assert_eq!(shown(&values, 0, name), "unreadable", "{name}");
    }
    for name in ["rows", "grid"] {
        let text = shown(&values, 0, name);
        assert!(text.contains("|?"), "{name}: {text}");
    }
    // Its ends look right. That they are not those of its table is seen once that is read.
    assert!(shown(&values, 0, "other").ends_with("@0 of 256"));
    for at in 1..60 {
        let far = (values.functions[0].variables.iter())
            .map(|known| (known.key.clone(), part(at * at * at, at * 5)))
            .collect();
        let values = watching.show(|view| view.parts = far);
        for name in unreadable {
            assert_eq!(shown(&values, 0, name), "unreadable", "{name}");
        }
        if at * 5 > 256 {
            assert_eq!(shown(&values, 0, "other"), "unreadable");
            assert!(shown(&values, 0, "fine").contains(" of 256"));
        }
    }
}

/// Arrays of the size that a contest has, beside what was there before they were.
const LARGE_ONES: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    static int grid[1005][1005], four[50][50][50][50]; static vector<int> graph[200005], cells[300][300]; static char text[1000005]; static bitset<100000> bits; static bool seen[2005][2005];
    deque<int> long_one(1000000, 5); vector<deque<int>> deques(10000, deque<int>(3, 1)); queue<vector<int>> queued; for (int i = 0; i < 10000; ++i) queued.push({i, i}); priority_queue<pair<long long, int>> heap; for (int i = 0; i < 200000; ++i) heap.push({i, i});
    vector<deque<vector<int>>> many(20000, deque<vector<int>>(1, vector<int>(1, 1)));
    vector<deque<vector<vector<int>>>> too_deep(60000, deque<vector<vector<int>>>(1, vector<vector<int>>(1, vector<int>(1, 1))));
    grid[1004][1004] = 1; four[49][49][49][49] = 2; graph[200004] = {3}; text[1000004] = 'x'; bits[0] = true;
    int n = 3; string s = "abc"; pair<int, int> p = {1, 2};
    vector<int> a = {1, 2}; vector<vector<int>> dp(1000, vector<int>(1000, 3)); vector<string> board(300, string(300, '.')); vector<vector<vector<int>>> deep(1000, vector<vector<int>>(2, vector<int>(2, 7))); vector<bool> flags(100000);
    for (int i = 0; i < 3; ++i) {
        n += a[0] + dp[0][0] + long_one[i] + grid[i][i];  // LARGE ONES
    }
    return n == 0;
}
"#;

/// Only what is visible is read, so even many large ones leave the others their time. What has too
/// many pieces says so before it takes any.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_large_containers_push_nothing_out() {
    let _quiet = quiet();
    let bare = Bare::of(LARGE_ONES);
    let mut watching = Watching::at(&bare, "", line_in(LARGE_ONES, "LARGE ONES"));
    let end = part(u64::MAX, u64::MAX);
    for turn in 0..60 {
        let is_at_end = turn % 2 == 1;
        let values = watching.values();
        let all = values.functions[0].variables.iter();
        let parts = all.map(|known| (known.key.clone(), end)).collect();
        let values = watching.show(|view| {
            view.parts = if is_at_end { parts } else { Default::default() };
        });
        let starts = |name: &str| shown(&values, 0, name);
        // What there was before.
        for (name, wanted) in [
            ("n", "3"),
            ("s", "\"abc\""),
            ("p", "(1, 2)"),
            ("i", "0"),
            ("a", "{1, 2}"),
        ] {
            assert_eq!(starts(name), wanted, "{name} in turn {turn}");
        }
        for (name, wanted) in [
            ("dp", ["[1000@0,0 0|1000:3 ", "[1000@990,979 990|1000:3 "]),
            (
                "board",
                ["#[300@0,0 0|300:...", "#[300@290,240 290|300:..."],
            ),
            ("deep", ["[2000@0,0 0.0|2:7 7", "[2000@1990,0 995.0|2:7 7"]),
            ("flags", ["{0, 0, 0", "{0, 0, 0"]),
            // The large ones.
            ("grid", ["[1005@0,0 0|1005:0 ", "[1005@995,984 995|1005:0 "]),
            (
                "four",
                [
                    "[125000@0,0 0.0.0|50:0 ",
                    "[125000@124990,29 49.49.40|50:0 ",
                ],
            ),
            ("graph", ["[200005@0,0 0|0:", "[200005@199995,0 199995|0:"]),
            ("cells", ["[90000@0,0 0.0|0:", "[90000@89990,0 299.290|0:"]),
            ("text", ["'····", "'····"]),
            ("bits", ["'0000", "'0000"]),
            (
                "seen",
                ["[2005@0,0 0|2005:0 ", "[2005@1995,1984 1995|2005:0 "],
            ),
            ("long_one", ["{5, 5, 5", "{5, 5, 5"]),
            (
                "deques",
                ["[10000@0,0 0|3:1 1 1", "[10000@9990,0 9990|3:1 1 1"],
            ),
            (
                "queued",
                ["[10000@0,0 0|2:0 0", "[10000@9990,0 9990|2:9990 9990"],
            ),
            ("heap", ["{(199999, 199999), ", "{"]),
            ("many", ["[20000@0,0 0.0|1:1", "[20000@19990,0 19990.0|1:1"]),
            ("too_deep", ["over the limit", "over the limit"]),
        ] {
            let text = starts(name);
            let wanted = wanted[usize::from(is_at_end)];
            assert!(text.starts_with(wanted), "{name} in turn {turn}: {text}");
        }
        assert!(starts("bits").contains("1'@99940 of 100000"));
        if is_at_end {
            assert!(starts("grid").ends_with(" 1]"));
            assert!(starts("four").ends_with(" 2]"));
            assert!(starts("graph").ends_with("|1:3]"));
            assert!(starts("text").ends_with("x'@999945 of 1000005"));
        }
    }
}

/// Pairs with containers in containers, before the variables that everybody looks at. Each of the four
/// had so many parts once that the time of a reading was over, and then `i` and `j` were not there.
const DEEP: &str = r#"#include <bits/stdc++.h>
using namespace std;
template <class T> using V = vector<T>;
int solve(int n) {
    pair<int, V<V<int>>> p = {1, V<V<int>>(60, V<int>(60, 5))}; pair<string, V<string>> q = {"ab", V<string>(90, "abcdefgh")};
    pair<V<V<V<int>>>, int> r = {V<V<V<int>>>(60, V<V<int>>(60, V<int>(60, 5))), 1}; pair<string, V<pair<string, V<string>>>> s = {"ab", {70, {"cd", V<string>(70, "abcdefgh")}}};
    int i = 0, j = 0;
    for (i = 0; i < n; ++i) {
        j = 2 * i;
        n += j == -1;  // DEEP
    }
    return p.first + r.second + q.second.size() + s.second.size();
}
int main() {
    pair<int, V<V<int>>> p = {1, V<V<int>>(60, V<int>(60, 5))}; pair<string, V<string>> q = {"ab", V<string>(90, "abcdefgh")};
    pair<V<V<V<int>>>, int> r = {V<V<V<int>>>(60, V<V<int>>(60, V<int>(60, 5))), 1}; pair<string, V<pair<string, V<string>>>> s = {"ab", {70, {"cd", V<string>(70, "abcdefgh")}}};
    int i = 7, j = 8;
    return solve(100) + i + j + p.first + r.second + q.second.size() + s.second.size() == 0;
}
"#;

/// Only what has room on the line of a value is read, so it does not matter how deep the rest lies.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_lie_deep_in_each_other_leave_the_small_ones() {
    let _quiet = quiet();
    let bare = Bare::of(DEEP);
    let mut watching = Watching::at(&bare, "", line_in(DEEP, "DEEP"));
    let mut asking = Asking::new("deep");
    let starts = [
        ("p", "(1, {{5, 5, 5"),
        ("q", r#"("ab", {"abcdefgh", "abc"#),
        ("r", "({{{5, 5, 5"),
        ("s", r#"("ab", {("cd", {"abcdefgh", "#),
    ];
    let check = |answer: &Answer<'_>, width: u16, step: u64| {
        for (at, [i, j]) in [[step, 2 * step], [7, 8]].into_iter().enumerate() {
            let Some(function) = answer.function(at) else {
                continue;
            };
            let names = function.variables.iter().map(|known| &known.name[..]);
            let names = names.filter(|name| *name != "n").collect::<Vec<_>>();
            assert_eq!(names, ["p", "q", "r", "s", "i", "j"]);
            for (name, number) in [("i", i), ("j", j)] {
                // They do not even come later.
                let value = text(&named(answer.values, at, name).value);
                assert_eq!(value, number.to_string(), "{name} with {width}");
            }
            for (name, start) in starts {
                let Some(value) = answer.value(at, name) else {
                    continue;
                };
                let value = text(value);
                assert!(value.starts_with(start), "{name} with {width}: {value}");
                assert!(value.ends_with('…'), "{name} with {width}: {value}");
                assert_eq!(value.chars().count(), usize::from(width));
            }
        }
    };
    let mut step = 0;
    for width in [80, 120, 200, 1000] {
        let size = ViewSize::of_area(width);
        watching.ask(
            &mut asking,
            |view| view.size = size,
            |answer| check(answer, width, step),
        );
        for _ in 0..5 {
            assert!(watching.step("next") && watching.step("next"));
            step += 1;
            watching.ask_after(&mut asking, "next", |answer| check(answer, width, step));
        }
    }
}

/// As many long texts as an area has room for that is 200 columns wide and 76 lines high. Each of them
/// lies somewhere else, so that is the most that one reading looks for.
const TEXTS: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    vector<vector<string>> table(120, vector<string>(120)); for (int i = 0; i < 120; ++i) for (int j = 0; j < 120; ++j) table[i][j] = string(17, 'x') + to_string(100 + i);
    vector<int> after = {1, 2}; int i = 0;
    return table.size() + after[0] + i == 0;  // TEXTS
}
"#;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_a_large_table_of_long_texts_are_all_there() {
    let _quiet = quiet();
    let bare = Bare::of(TEXTS);
    let mut watching = Watching::at(&bare, "", line_in(TEXTS, "TEXTS"));
    let mut asking = Asking::new("texts");
    let key = named(&watching.values(), 0, "table").key.clone();
    for first in [0, 1, 44] {
        let part = ArrayPart {
            row: first,
            rows: 76,
            column: None,
        };
        watching.ask(
            &mut asking,
            |view| {
                view.size = ViewSize::of_area(200);
                view.order = vec![key.clone()];
                view.parts = BTreeMap::from([(key.clone(), part)]);
            },
            |answer| {
                assert_eq!(text(&named(answer.values, 0, "i").value), "0");
                if let Some(value) = answer.value(0, "after") {
                    assert_eq!(text(value), "{1, 2}");
                }
                let Some(value) = answer.value(0, "table") else {
                    return;
                };
                let Shown::Table { array, .. } = value else {
                    panic!("{value:?}");
                };
                assert_eq!((array.total, array.first), (120, first));
                assert_eq!(array.rows.len(), 76);
                for (at, row) in array.rows.iter().enumerate() {
                    let wanted = format!("\"{}{}\"", "x".repeat(17), 100 + first as usize + at);
                    let cells = &row.content.as_ref().unwrap().cells;
                    assert_eq!(cells.len(), 67);
                    assert!(cells.iter().all(|cell| *cell == wanted), "{cells:?}");
                }
            },
        );
    }
}

/// What a program writes with this header of atc is what the screen has to show.
pub(super) const DEBUG_HEADER: &str = include_str!("../../assets/debug.hpp");

/// Behind [`DEBUG_HEADER`]. The program says what each of the variables behind `SAY` holds.
const TUPLES: &str = r#"
#include <bits/stdc++.h>
using namespace std;
#define SAY(name) (cerr << #name << ' ', atc_debug::detail::print_value(cerr, name), cerr << '\n');
template <class T> using V = vector<T>;
using T3 = tuple<int, int, int>;
struct None {};
int all(const T3& constant, tuple<string, int>&& moved) {
    SAY(constant) SAY(moved)
    return get<0>(constant);  // ARGUMENTS
}
int main() {
    tuple<int, string, char> mixed = {1, "a\"b", 'c'}; tuple<> nothing; tuple<long long> one = {1ll << 40}; tuple<char, char, int, char> packed = {'a', 'b', 3, 'd'}; tuple<char, long long, char, short, double> gaps = {'x', -5, 'y', 7, .5};
    tuple<bool, float, unsigned, __int128> numbers = {true, 2.5f, 4000000000u, (__int128)1 << 100}; tuple<int, tuple<int, tuple<int, string>>> deep = {1, {2, {3, "x"}}}; tuple<T3, pair<int, tuple<char, int>>, int> both = {{1, 2, 3}, {4, {'z', 5}}, 6};
    pair<tuple<int, int>, tuple<>> in_pair = {{1, 2}, {}}; const T3 fixed = {7, 8, 9}; auto made = make_tuple(1, 2.5, 'q'); auto [x, y, z] = T3{1, 2, 3}; T3& same = get<0>(both); tuple<string, string> texts = {string(5, 'a'), string(40, 'b')};
    V<T3> v = {{1, 2, 3}, {4, 5, 6}}; deque<T3> d(v.begin(), v.end()); array<T3, 2> a = {v[0], v[1]}; T3 raw[2] = {v[1], v[0]}; queue<T3> q(d); stack<T3> st(d); V<tuple<int, V<int>>> lists = {{1, {2, 3}}, {4, {}}};
    tuple<V<int>, deque<string>, array<int, 2>, int> holds = {{1, 2}, {"x", "yz"}, {3, 4}, 5}; tuple<V<T3>, V<V<int>>> rows = {v, {{1}, {2, 3}}}; tuple<int, queue<int>, stack<int>> adapters = {1, queue<int>({1, 2}), stack<int>({1, 2})}; tuple<int, bitset<5>, int> bits = {1, 5, 2}; tuple<int, V<bool>> flags; get<0>(flags) = 9;
    V<V<tuple<int, char>>> table = {{{1, 'a'}, {2, 'b'}}, {}, {{3, 'c'}}}; priority_queue<T3, V<T3>, greater<T3>> heap; heap.push({3, 1, 1}); heap.push({1, 2, 2});
    int n = 1; tuple<int&, int&> tied(n, n); tuple<int, None> empty_one; tuple<int, int*> pointed = {1, nullptr}; tuple<int, list<int>> other = {1, {1}}; V<tuple<int, None>> others(2);
    SAY(mixed) SAY(nothing) SAY(one) SAY(packed) SAY(gaps) SAY(numbers) SAY(deep) SAY(both) SAY(in_pair) SAY(fixed) SAY(made) SAY(same) SAY(texts) SAY(v) SAY(d) SAY(a) SAY(raw) SAY(q) SAY(st) SAY(lists) SAY(holds) SAY(rows) SAY(adapters) SAY(bits)
    return x + y + z + all(v[0], {"x", 1}) + heap.size() + table.size() == 0;  // TUPLES
}
"#;

/// Any elements in a tuple, in the order in which the program has them, and tuples in any container.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_tuples_are_those_of_the_debug_header() {
    let _quiet = quiet();
    let source = format!("{DEBUG_HEADER}{TUPLES}");
    let bare = Bare::of(&source);
    let mut watching = Watching::at(&bare, "", line_in(&source, "TUPLES"));
    let mut asking = Asking::new("tuples");
    let mut compared = 0;
    for (width, others) in [(1000, true), (200, false)] {
        let size = ViewSize::of_area(width);
        let said = std::fs::read_to_string(&watching.errors).unwrap();
        watching.ask(
            &mut asking,
            |view| view.size = size,
            |answer| {
                for line in said.lines() {
                    let (name, wanted) = line.split_once(' ').unwrap();
                    if let Some(value) = answer.value(0, name) {
                        let value = text(value);
                        assert_eq!(value.split(" columns").next(), Some(wanted), "{name}");
                    }
                }
                for (name, wanted) in [
                    (
                        "table",
                        "[3@0,0 0|2:(1, 'a') (2, 'b') / 1|0: / 2|1:(3, 'c')]",
                    ),
                    ("heap", "{(1, 2, 2), (3, 1, 1)}"),
                    ("flags", "(9, {})"),
                    ("x", "1"),
                    ("tied", "unsupported"),
                    ("empty_one", "unsupported"),
                    ("pointed", "unsupported"),
                    ("other", "unsupported"),
                    ("others", "unsupported"),
                ] {
                    if let Some(value) = answer.value(0, name).filter(|_| others) {
                        assert_eq!(text(value), wanted, "{name}");
                    }
                }
            },
        );
        compared += said.lines().count();
    }
    assert_eq!(compared, 2 * 24);
    drop(watching);

    let watching = Watching::at(&bare, "", line_in(&source, "ARGUMENTS"));
    let values = watching.values();
    assert_eq!(
        line_text(&values.functions[0]),
        r#"all: constant=(1, 2, 3) moved=("x", 1)"#
    );
}

/// As with `-D_GLIBCXX_DEBUG`: the containers of the library are other ones then.
const CHECKED: &str = r#"#define _GLIBCXX_DEBUG
#include <bits/stdc++.h>
using namespace std;
int main() {
    int a[2] = {1, 2}; char s[3] = "ab"; array<int, 2> b = {3, 4}; string t = "t"; pair<int, int> p = {1, 2};
    vector<int> v = {1}; deque<int> d = {1}; queue<int> q; q.push(1); stack<int> st; st.push(1); priority_queue<int> pq; pq.push(1); bitset<4> bits(5); vector<int> av[2] = {{1}, {2}};
    return a[0] + b[0] + v[0] == 0;  // CHECKED
}
"#;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_checked_containers_are_unsupported() {
    let _quiet = quiet();
    let bare = Bare::of(CHECKED);
    let watching = Watching::at(&bare, "", line_in(CHECKED, "CHECKED"));
    assert_eq!(
        line_text(&watching.values().functions[0]),
        "main: a={1, 2} s='ab·'@0 of 3 b={3, 4} t=\"t\" p=(1, 2) v=unsupported d=unsupported \
         q=unsupported st=unsupported pq=unsupported bits=unsupported av=unsupported"
    );
}
