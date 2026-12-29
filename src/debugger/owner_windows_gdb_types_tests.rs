//! Types are told by what is in them: classes with the name and the size of one of the library, but
//! with other members, have no values, and nothing that was read before changes what a variable is.

use super::*;

/// The function `own` has classes of its own with the names and the sizes of those of the library,
/// which `main` has: compiled apart, with `-DOWN`, and linked. In the end only what a pointer points
/// to, and what an array holds, differ from those. C++ does not allow such a program, but it runs.
const OWN: &str = r#"#ifndef OWN
#include <bits/stdc++.h>
using namespace std;
int own(int n);
int main() {
    vector<int> other_members = {1, 2, 3}; deque<int> other_deque = {4, 5}; vector<long long> number_inside = {6};
    vector<short> other_pointer = {7, 8}; deque<short> other_pieces = {9}; string other_text = "ab"; vector<bool> other_words = {1, 0};
    bitset<70> other_bits = 5; array<int, 4> other_elements = {1, 2, 3, 4}; array<int, 2> other_count = {5, 6};
    pair<int, vector<int>> deep = {1, {2, 3}}; vector<vector<int>> deeper = {{1}, {2, 3}}; int n = 1;
    n += other_members[0];  // LIBRARY
    n += own(n);
    n += own(n);
    return n == 0;
}
#else
typedef unsigned long long Size;
template <class T> struct Three { T *_M_start, *_M_finish, *_M_end_of_storage; };
template <class T> struct End { T *_M_cur, *_M_first, *_M_last, **_M_node; };
template <class T> struct Map { T **_M_map; Size _M_map_size; End<T> _M_start, _M_finish; };
template <class T> struct Bit { T *_M_p; unsigned _M_offset; };
template <class T> struct Bits { Bit<T> _M_start, _M_finish; T *_M_end_of_storage; };
struct Text { unsigned char *_M_p; };
struct Number { int _M_impl; void *more[2]; };
namespace std {
template <class T> struct allocator {};
template <class T> struct char_traits {};
template <class T, class A = allocator<T>> struct vector { T *data; Size count, room; };
template <> struct vector<long long, allocator<long long>> { int _M_impl; void *more[2]; };
template <> struct vector<short, allocator<short>> { Three<unsigned short> _M_impl; };
template <> struct vector<bool, allocator<bool>> { Bits<unsigned short> _M_impl; };
template <class T, class A = allocator<T>> struct deque { T *data; Size count, more[8]; };
template <> struct deque<short, allocator<short>> { Map<unsigned short> _M_impl; };
inline namespace __cxx11 {
template <class C, class T = char_traits<C>, class A = allocator<C>> struct basic_string { Text _M_dataplus; Size _M_string_length, more[2]; };
}
template <Size N> struct bitset { unsigned short _M_w[8]; };
template <class T, Size N> struct array { short _M_elems[2 * N]; };
template <> struct array<int, 2> { int _M_elems[1], more; };
template <class A, class B> struct __pair_base {};
template <class A, class B> struct pair : __pair_base<A, B> { A first; B second; };
}
using namespace std;
int held[4] = {7, 8, 9, 10}, *rows = held;
unsigned short small[256] = {11, 12}, *pieces = small;
unsigned char letters[] = "xyz";
int own(int n) {
    vector<int> other_members = {held, (Size)(held + 2), (Size)(held + 4)}; deque<int> other_deque = {held, 4, {}}; vector<long long> number_inside = {};
    vector<short> other_pointer = {{small, small + 2, small + 2}}; End<unsigned short> begin = {small, small, small + 256, &pieces}, end = {small + 2, small, small + 256, &pieces};
    deque<short> other_pieces = {{&pieces, 1, begin, end}}; __cxx11::basic_string<char> other_text = {{letters}, 3, {}}; vector<bool> other_words = {{{small, 0}, {small, 9}, small + 1}};
    bitset<70> other_bits = {{5}}; array<int, 4> other_elements = {{1, 2, 3, 4}}; array<int, 2> other_count = {{5}, 6};
    pair<int, vector<int>> deep = {}; deep.first = 5; deep.second = other_members; vector<vector<int>> deeper = {&other_members, 1, 1};
    return n + deep.first + rows[0];  // OWN
}
#endif
"#;

/// In both orders, and in each function alone: nothing of a type is taken for one that has only the
/// same name.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_other_classes_with_the_same_name_are_not_shown() {
    let library = [
        ("other_members", "{1, 2, 3}"),
        ("other_deque", "{4, 5}"),
        ("number_inside", "{6}"),
        ("other_pointer", "{7, 8}"),
        ("other_pieces", "{9}"),
        ("other_text", "\"ab\""),
        ("other_words", "{1, 0}"),
        ("other_elements", "{1, 2, 3, 4}"),
        ("other_count", "{5, 6}"),
        ("deep", "(1, {2, 3})"),
        ("deeper", "[2@0,0 0|1:1 / 1|2:2 3]"),
    ];
    let assert_library = |function: &Function| {
        assert!(function.is_main);
        for (name, expected) in library {
            let known = function.variables.iter().find(|known| known.name == name);
            assert_eq!(text_of(known.unwrap()), expected, "{name}");
        }
    };
    let assert_own = |function: &Function| {
        assert!(function.name.starts_with("own("), "{}", function.name);
        for (name, _) in library.iter().chain(&[("other_bits", "")]) {
            let known = function.variables.iter().find(|known| known.name == *name);
            assert_eq!(text_of(known.unwrap()), "unsupported", "{name}");
        }
        let n = function.variables.iter().find(|known| known.name == "n");
        assert_ne!(text_of(n.unwrap()), "unsupported");
    };

    let _quiet = quiet();
    let bare = Bare::of_parts(OWN, &["-DLIBRARY", "-DOWN"]);
    let (in_library, in_own) = (line_in(OWN, "LIBRARY"), line_in(OWN, "OWN"));
    for first in [in_library, in_own] {
        let mut watching = Watching::at(&bare, "", first);
        let all = [in_library, in_own].map(|line| json!({"line": line}));
        let set = json!({"source": {"path": bare.root.join("A.cpp")}, "breakpoints": all});
        watching.stopped.dap.request("setBreakpoints", set);
        let mut last = watching.values();
        if first == in_library {
            assert_eq!(last.functions.len(), 1);
            assert_library(&last.functions[0]);
            assert!(watching.step("continue"));
            last = watching.next_values(&last);
        }
        // Both functions are there now, the one that stopped first.
        for call in 1..=2 {
            assert_eq!(last.functions.len(), 2);
            assert_own(&last.functions[0]);
            assert_library(&last.functions[1]);
            assert_eq!(watching.step("continue"), call == 1);
            if call == 1 {
                last = watching.next_values(&last);
            }
        }
    }
}

/// Variables `a` of other types and lengths. The input says from which one on they are made.
const ALONE: &str = r#"#include <bits/stdc++.h>
using namespace std;
int block(int k) {
    if (k == 0) {
        deque<int> a = {1, 2, 3};
        return a[0];  // DEQUE
    } else if (k == 1) {
        stack<int> a({1, 2, 3});
        return a.top();  // STACK
    } else if (k == 2) {
        vector<bool> a = {true, false};
        return a[0];  // FLAGS
    }
    int a[4] = {k, 1};
    return a[0];  // PLAIN
}
template <class T> int of(T x) {
    T a = x;
    return sizeof(a);  // OF
}
int sized(int n) {
    int a[n];
    iota(a, a + n, n);
    return a[0];  // SIZED
}
int grid(int n) {
    vector<int> a[n];
    a[n - 1] = {n};
    return a[0].size();  // GRID
}
int main() {
    int from, to, s = 0;
    cin >> from >> to;
    for (int k = from; k < to; ++k) {
        if (k < 4) s += block(k);
        if (k == 4) s += of(7);
        if (k == 5) s += of(string("t"));
        if (k == 6) s += of(vector<int>{1, 2});
        if (k == 7) s += of(queue<int>({1, 2}));
        if (k >= 8 && k < 11) s += sized(k * k % 6 + 1);
        if (k >= 11) s += grid(k * k % 3 + 1);
    }
    return s == 0;
}
"#;

/// What a variable is does not depend on which others were read before it: other blocks with the same
/// name, other arguments of a template, and other lengths of the same array.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_with_the_same_key_are_the_same_at_the_first_stop() {
    let cases = [
        ("DEQUE", "{1, 2, 3}"),
        ("STACK", "{3, 2, 1}"),
        ("FLAGS", "{1, 0}"),
        ("PLAIN", "{3, 1, 0, 0}"),
        ("OF", "7"),
        ("OF", "\"t\""),
        ("OF", "{1, 2}"),
        ("OF", "{1, 2}"),
        ("SIZED", "{5, 6, 7, 8, 9}"),
        ("SIZED", "{4, 5, 6, 7}"),
        ("SIZED", "{5, 6, 7, 8, 9}"),
        ("GRID", "[2@0,0 0|0: / 1|1:2]"),
        ("GRID", "[1@0,0 0|1:1]"),
    ];
    let last = cases.len();
    let a = |values: &Values| {
        let function = &values.functions[0];
        let known = function.variables.iter().find(|known| known.name == "a");
        text_of(known.unwrap())
    };

    let _quiet = quiet();
    let bare = Bare::of(ALONE);
    for (at, (mark, expected)) in cases.into_iter().enumerate() {
        let input = format!("{at} {last}\n");
        let watching = Watching::at(&bare, &input, line_in(ALONE, mark));
        assert_eq!(a(&watching.values()), expected, "{at} alone");
    }
    let mut watching = Watching::at(&bare, &format!("0 {last}\n"), line_in(ALONE, cases[0].0));
    let marks = ["DEQUE", "STACK", "FLAGS", "PLAIN", "OF", "SIZED", "GRID"];
    let all = marks.map(|mark| json!({"line": line_in(ALONE, mark)}));
    let set = json!({"source": {"path": bare.root.join("A.cpp")}, "breakpoints": all});
    watching.stopped.dap.request("setBreakpoints", set);
    let mut values = watching.values();
    for (at, (mark, expected)) in cases.into_iter().enumerate() {
        assert_eq!(watching.line(), i64::from(line_in(ALONE, mark)), "{at}");
        assert_eq!(a(&values), expected, "{at} after the others");
        if at + 1 < last {
            assert!(watching.step("continue"));
            values = watching.next_values(&values);
        }
    }
}
