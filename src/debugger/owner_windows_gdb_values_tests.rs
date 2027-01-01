//! The variables that GDB reads for the screen of atc (`adapter/gdb_values.py`), in the hook of the
//! product, with this test as the owner of the pipes and as the editor. What is shown where is
//! checked for programs that a contest could have, one line after the other.

use super::*;
use crate::debugger::platform::values_pipe::{Names, ValuesPipes};
use crate::debugger::values::asking::{Answer, Asking, Patience};
use crate::debugger::values::{
    ArrayPart, Function, Index, Missing, Question, Reading, Row, Rows, Shown, ValueStore, Values,
    ValuesSnapshot, ValuesStatus, ValuesView, Variable, VariableKey, ViewSize, asking,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

#[path = "owner_windows_gdb_containers_tests.rs"]
mod containers;
#[path = "owner_windows_gdb_nodes_tests.rs"]
mod nodes;
#[path = "owner_windows_gdb_step_tests.rs"]
mod steps;
#[path = "owner_windows_gdb_types_tests.rs"]
mod types;

/// The parts that read the variables, as the hook of the product has them.
const VALUES: &str = include_str!("adapter/gdb_values.py");
const VALUES_CORE: &str = include_str!("adapter/values_core.py");

/// How long atc lets the last values stand while it waits for the next ones. Everything here takes
/// a part of that.
const SOON: Duration = Duration::from_secs(10);

/// A program that stopped, with the pipes of its variables.
struct Watching {
    stopped: Stopped,
    /// The number that the stop has for atc: how many times the program was let go on (`step`), and
    /// one for the first stop. Not how many stops GDB told the editor of: a function that it calls for
    /// the editor ends with one as well, which is none for atc. GDB tells atc of a stop on its own, and
    /// that can come later than what it tells the editor.
    stops: u64,
    /// Where the program writes its errors.
    errors: PathBuf,
    store: Arc<ValueStore>,
    pipes: Option<ValuesPipes>,
    view: ValuesView,
}

impl Watching {
    /// `bare` with `input` until `line`, and everything in an area of 60 columns visible.
    fn at(bare: &Bare, input: &str, line: u32) -> Self {
        Self::with(bare, &adapter::gdb_launch_hook(), input, line)
    }

    fn with(bare: &Bare, hook: &str, input: &str, line: u32) -> Self {
        let store = Arc::new(ValueStore::default());
        let generation = ExecutionGeneration(1);
        // The pipes of the program before are closed by their own threads.
        let mut pipes = until("the names of the pipes", SOON, || {
            let feed = store.begin(generation, Instant::now());
            ValuesPipes::create(&Names::new(&bare.id, generation), feed).ok()
        });
        let view = ValuesView {
            is_visible: true,
            size: ViewSize::of_area(60),
            ..ValuesView::default()
        };
        store.show(view.clone(), Instant::now());
        let stopped = Stopped::at_line(bare, hook, input, line, |gdb| {
            let gdb = i32::try_from(gdb.id()).unwrap();
            let deadline = Instant::now() + SOON;
            while status(&store) == Some(ValuesStatus::Connecting) && Instant::now() < deadline {
                pipes.check(|client, at| {
                    client.is_some_and(|client| client.id().pid == gdb && client.started_by(at))
                });
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            stopped,
            stops: 1,
            errors: bare.root.join("err.txt"),
            store,
            pipes: Some(pipes),
            view,
        }
    }

    fn snapshot(&self) -> ValuesSnapshot {
        self.store.snapshot().unwrap()
    }

    /// The answer for the newest view at this stop, once it has everything that is coming.
    fn answer(&self) -> Reading {
        until("the values", SOON, || {
            let snapshot = self.snapshot();
            assert_ne!(snapshot.status, ValuesStatus::Unavailable);
            let is_coming = match &snapshot.reading {
                Reading::Current(values) => is_coming(values),
                _ => false,
            };
            (snapshot.is_answered && !is_coming).then_some(snapshot.reading)
        })
    }

    fn values(&self) -> Arc<Values> {
        match self.answer() {
            Reading::Current(values) => values,
            other => panic!("{other:?}"),
        }
    }

    /// The answer for a view that `change` makes.
    fn show(&mut self, change: impl FnOnce(&mut ValuesView)) -> Arc<Values> {
        change(&mut self.view);
        self.store.show(self.view.clone(), Instant::now());
        self.values()
    }

    /// Goes on with `command`. `false` if the program ends instead of stopping again. The values
    /// are never those of the stop before once GDB has told of the next one to the editor and atc.
    fn step(&mut self, command: &str) -> bool {
        let Stopped { dap, thread, .. } = &mut self.stopped;
        dap.send(command, json!({"threadId": *thread}));
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(event) = dap.event_within("stopped", Duration::from_millis(5)) {
                *thread = event["body"]["threadId"].as_i64().unwrap();
                self.stops += 1;
                return true;
            }
            if dap.events.iter().any(|event| event["event"] == "exited") {
                return false;
            }
            assert!(Instant::now() < deadline, "neither a stop nor an end");
        }
    }

    /// The answer for the stop after the one with `last`, which GDB may not have told atc of yet.
    fn next_values(&self, last: &Arc<Values>) -> Arc<Values> {
        until("the values of the next stop", SOON, || {
            let values = self.values();
            (!Arc::ptr_eq(&values, last)).then_some(values)
        })
    }

    /// As `show`, until nothing is missing of what `check` wants to see, which looks at every answer.
    fn ask(
        &mut self,
        asking: &mut Asking,
        change: impl FnOnce(&mut ValuesView),
        check: impl Fn(&Answer<'_>),
    ) -> Arc<Values> {
        change(&mut self.view);
        self.store.show(self.view.clone(), Instant::now());
        let first = self.first_answer(None);
        asking.complete(&self.store, &self.view, first, &check)
    }

    /// Goes on with `command`, and the program stops again: as `ask`, for that stop.
    fn ask_after(
        &mut self,
        asking: &mut Asking,
        command: &str,
        check: impl Fn(&Answer<'_>),
    ) -> Arc<Values> {
        if !self.step(command) {
            let errors = std::fs::read(&self.errors).unwrap_or_default();
            panic!(
                "the program ended without another stop: {}",
                super::text(&errors)
            );
        }
        let first = self.first_answer(None);
        asking.complete(&self.store, &self.view, first, &check)
    }

    /// As `ask`, for what comes after `last` at the same stop without another question.
    fn ask_behind(
        &self,
        asking: &mut Asking,
        last: &Arc<Values>,
        check: impl Fn(&Answer<'_>),
    ) -> Arc<Values> {
        let first = self.first_answer(Some(last));
        asking.complete(&self.store, &self.view, first, &check)
    }

    /// The first answer for the newest view at this stop other than `last`, and what it is the answer
    /// to: both from one look. One for the stop before, which can come as long as GDB has told only the
    /// editor of this one, is not taken for it.
    fn first_answer(&self, last: Option<&Arc<Values>>) -> (Question, Arc<Values>) {
        until("the values", SOON, || {
            let is_there = self.store.stop() >= self.stops;
            let snapshot = self.snapshot();
            assert_ne!(snapshot.status, ValuesStatus::Unavailable);
            if !is_there || !snapshot.is_answered {
                return None;
            }
            let Reading::Current(values) = snapshot.reading else {
                panic!("{snapshot:?}");
            };
            let of = snapshot.answer_to.unwrap();
            assert_eq!(of.stop, self.stops, "not the stop after the last step");
            let is_new = last.is_none_or(|last| !Arc::ptr_eq(last, &values));
            is_new.then_some((of, values))
        })
    }

    /// Lets the editor look at the variable `name` or change it, as with a watch expression.
    fn evaluate(&mut self, expression: &str) -> Value {
        let trace = json!({"threadId": self.stopped.thread, "levels": 1});
        let trace = self.stopped.dap.request("stackTrace", trace);
        let frame = &trace["body"]["stackFrames"][0]["id"];
        let expression = json!({"expression": expression, "frameId": frame, "context": "watch"});
        let answer = self.stopped.dap.request("evaluate", expression);
        assert_eq!(answer["success"], true, "{answer}");
        answer["body"]["result"].clone()
    }

    /// Gives the variable `name` another value, as in the list of variables of VS Code.
    fn set_variable(&mut self, name: &str, value: &str) {
        let trace = json!({"threadId": self.stopped.thread, "levels": 1});
        let trace = self.stopped.dap.request("stackTrace", trace);
        let frame = json!({"frameId": trace["body"]["stackFrames"][0]["id"]});
        let scopes = self.stopped.dap.request("scopes", frame);
        let locals = scopes["body"]["scopes"].as_array().unwrap().iter();
        let mut locals = locals.filter(|scope| scope["name"] == "Locals");
        let locals = &locals.next().unwrap()["variablesReference"];
        let all = json!({"variablesReference": locals});
        self.stopped.dap.request("variables", all);
        let set = json!({"variablesReference": locals, "name": name, "value": value});
        let answer = self.stopped.dap.request("setVariable", set);
        assert_eq!(answer["success"], true, "{answer}");
    }

    fn line(&mut self) -> i64 {
        let trace = json!({"threadId": self.stopped.thread, "levels": 1});
        let trace = self.stopped.dap.request("stackTrace", trace);
        trace["body"]["stackFrames"][0]["line"].as_i64().unwrap()
    }
}

fn status(store: &ValueStore) -> Option<ValuesStatus> {
    store.snapshot().map(|snapshot| snapshot.status)
}

/// A value on one line, with what is not in it: `{1, 2 ..7}` has 7 elements.
fn text(shown: &Shown) -> String {
    fn rows<Cells>(array: &Rows<Cells>, text: impl Fn(&Cells) -> String) -> String {
        let rows = array.rows.iter().map(|row| {
            let indices = row.indices.iter().map(Index::to_string).collect::<Vec<_>>();
            let content = match &row.content {
                None => row
                    .missing
                    .map_or("?".into(), |missing| format!("?{missing:?}")),
                Some(content) => format!("{}:{}", content.length, text(&content.cells)),
            };
            format!("{}|{content}", indices.join("."))
        });
        let rows = rows.collect::<Vec<_>>().join(" / ");
        let more = if array.is_whole { "" } else { "+" };
        format!(
            "[{}{more}@{},{} {rows}]",
            array.total, array.first, array.column
        )
    }
    match shown {
        Shown::One { text, .. } => text.clone(),
        Shown::Row {
            length,
            first,
            cells,
            missing,
            ..
        } => {
            let whole = *first == 0 && cells.len() as u64 == *length;
            let part = if whole {
                String::new()
            } else {
                format!("@{first} of {length}")
            };
            let missing = missing.map_or(String::new(), |missing| format!(" {missing:?}"));
            format!("{{{}}}{part}{missing}", cells.join(", "))
        }
        Shown::Line {
            length,
            first,
            text,
        } => format!("'{text}'@{first} of {length}"),
        Shown::Table { array, .. } => rows(array, |cells| cells.join(" ")),
        Shown::Board(array) => format!("#{}", rows(array, Clone::clone)),
        Shown::Folded(lengths) => format!("folded {lengths:?}"),
        Shown::Coming(_) => "coming".into(),
        Shown::Unsupported => "unsupported".into(),
        Shown::Unreadable => "unreadable".into(),
        Shown::LimitExceeded => "over the limit".into(),
    }
}

/// The variable `name` of the function with the place `function`.
fn named<'a>(values: &'a Values, function: usize, name: &str) -> &'a Variable {
    let variables = &values.functions[function].variables;
    let found = variables.iter().find(|known| known.name == name);
    found.unwrap_or_else(|| panic!("no {name} in {variables:?}"))
}

fn shown(values: &Values, function: usize, name: &str) -> String {
    text_of(named(values, function, name))
}

fn text_of(variable: &Variable) -> String {
    text(&variable.value)
}

fn line_text(function: &Function) -> String {
    let variables = function.variables.iter();
    let variables = variables.map(|known| format!("{}={}", known.name, text(&known.value)));
    let name = function.name.split('(').next().unwrap();
    format!("{name}: {}", variables.collect::<Vec<_>>().join(" "))
}

fn all_text(values: &Values) -> String {
    let functions = values.functions.iter().map(line_text);
    functions.collect::<Vec<_>>().join(" || ")
}

/// Whether another answer at this stop has more.
fn is_coming(values: &Values) -> bool {
    let mut variables = values.functions.iter().flat_map(|it| &it.variables);
    variables.any(|known| asking::lacks(&known.value, Missing::Coming))
}

/// Every variable of a function with its value, in the order in which they come.
type Wanted<'a> = (&'a str, &'a [(&'a str, &'a str)]);

/// The answer has these functions with these variables and values, and nothing else. What did not come
/// for want of time is asked for again: values, and `main` if it is one of them.
fn check_all(answer: &Answer<'_>, wanted: &[Wanted<'_>]) {
    let functions = &answer.values.functions;
    assert!(functions.len() <= wanted.len(), "{functions:?}");
    for (at, (name, variables)) in wanted.iter().enumerate() {
        let Some(function) = answer.function(at) else {
            continue;
        };
        assert_eq!(function.name.split('(').next(), Some(*name));
        let names = function.variables.iter().map(|known| known.name.as_str());
        let names = names.collect::<Vec<_>>();
        let expected = variables.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        assert_eq!(names, expected, "{function:?}");
        for (name, expected) in *variables {
            if let Some(value) = answer.value(at, name) {
                assert_eq!(text(value), *expected, "{name} of {}", function.name);
            }
        }
    }
}

/// Loops, blocks, and declarations of every sort, with the same names again and again.
const LINES: &str = r#"#include <bits/stdc++.h>
using namespace std;
int one(int v) { return v; }
int solve(int n, const vector<int>& a) {
    int b, c = 3; string s;
    b = 2;
    for (int i = 0; i < 2; ++i) {
        int x = a[i];
        c += x;
    }
    vector<vector<int>> g(n,
        vector<int>(one(2), 7));
    {
        vector<int> v(3, 1);
        c += v[0];
        {
            vector<int> v(1, 4);
            c += v[0];
        }
        c += v[1];
    }
    for (auto row : g) {
        c += row[0];
    }
    for (int x : a) c += x;
    for (auto [p, q] : vector<pair<int, int>>{{1, 2}}) {
        c += p * q;
    }
    if (int w = one(5); w > 2) {
        c += w;
    }
    switch (n) {
        case 1: { int only = 1; c += only; break; }
        default: { int other = 2;
            c += other; }
    }
    auto twice = [&](int k) {
        int r = 2 * k;
        return r + c;
    };
    c = twice(c);
    return b + c;
}
int main() {
    int n = 2;
    vector<int> a = {5, 6};
    int s = solve(n, a);
    return s == 0;
}
"#;

/// What is there of `solve` in `LINES` at every stop, beside its arguments, after the line. Nothing
/// comes before its declaration, and what an inner block declares is gone behind it. Counters stay
/// also where the head of their loop comes again. `?` is a value without a meaning (`agreed`): the
/// loops on 22 and 25 have not given `row` and `x` their next one, and the last stop is on the way
/// out, where `s` and `g` are destroyed already.
const LINES_SHOW: &str = "\
5
6 b=2 c=3 s=\"\"
7 b=2 c=3 s=\"\"
8 b=2 c=3 s=\"\" i=0
9 b=2 c=3 s=\"\" i=0 x=5
7 b=2 c=8 s=\"\" i=0
8 b=2 c=8 s=\"\" i=1
9 b=2 c=8 s=\"\" i=1 x=6
7 b=2 c=14 s=\"\" i=1
12 b=2 c=14 s=\"\"
14 b=2 c=14 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7]
15 b=2 c=14 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] v={1, 1, 1}
17 b=2 c=15 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] v={1, 1, 1}
18 b=2 c=15 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] v={4}
19 b=2 c=19 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] v={4}
20 b=2 c=19 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] v={1, 1, 1}
21 b=2 c=20 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] v={1, 1, 1}
22 b=2 c=20 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7]
23 b=2 c=20 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] row={7, 7}
24 b=2 c=27 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] row={7, 7}
22 b=2 c=27 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] row=?
23 b=2 c=27 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] row={7, 7}
24 b=2 c=34 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] row={7, 7}
22 b=2 c=34 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] row=?
25 b=2 c=34 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] x=?
26 b=2 c=45 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7]
27 b=2 c=45 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] q=2 p=1
26 b=2 c=47 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] q=2 p=1
28 b=2 c=47 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] q=2 p=1
29 b=2 c=47 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7]
30 b=2 c=47 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] w=5
32 b=2 c=52 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7]
34 b=2 c=52 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7]
35 b=2 c=52 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] other=2
40 b=2 c=54 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] twice=unsupported
41 b=2 c=54 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] twice=unsupported
42 b=2 c=162 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] twice=unsupported
43 b=2 c=162 s=\"\" g=[2@0,0 0|2:7 7 / 1|2:7 7] twice=unsupported
42 b=2 c=162 s=? g=? twice=unsupported
";

/// Loops that begin on one line, as contests have them.
const ONE_LINE: &str = r#"#include <bits/stdc++.h>
#define rep(i, n) for (int i = 0; i < (int)(n); ++i)
using namespace std;
int main() {
    int r = 0;
    rep(i, 2) rep(j, 2) {
        r += i * j;
    }
    for (int i = 0; i < 2; ++i) if (i) for (int j = 0; j < 2; ++j)
        r += i * j;
    rep(i, 1) rep(j, 2) rep(k, 1) {
        r += j + k;
    }
    rep(i, 2) { vector<int> v(2, i); rep(j, 1) {
        r += v[j];
    } }
    map<string, int> m = {{"a", 1}};
    rep(i, 1) for (auto [s, c] : m) {
        r += c;
    }
    return r == 0;
}
"#;

const ONE_LINE_SHOW: &str = "\
6 main: r=0
7 main: r=0 i=0 j=0
6 main: r=0 i=0 j=0
7 main: r=0 i=0 j=1
6 main: r=0 i=0 j=1
7 main: r=0 i=1 j=0
6 main: r=0 i=1 j=0
7 main: r=0 i=1 j=1
6 main: r=1 i=1 j=1
9 main: r=1
10 main: r=1 i=1 j=0
9 main: r=1 i=1 j=0
10 main: r=1 i=1 j=1
9 main: r=2 i=1 j=1
11 main: r=2
12 main: r=2 i=0 j=0 k=0
11 main: r=2 i=0 j=0 k=0
12 main: r=2 i=0 j=1 k=0
11 main: r=3 i=0 j=1 k=0
14 main: r=3
15 main: r=3 i=0 v={0, 0} j=0
14 main: r=3 i=0 v={0, 0} j=0
16 main: r=3 i=0 v={0, 0}
14 main: r=3 i=0
15 main: r=3 i=1 v={1, 1} j=0
14 main: r=4 i=1 v={1, 1} j=0
16 main: r=4 i=1 v={1, 1}
14 main: r=4 i=1
22 main: r=4
17 main: r=4
22 main: r=4 m=?
17 main: r=4 m=?
18 main: r=4 m={\"a\": 1}
19 main: r=4 m={\"a\": 1} i=0 s=\"a\" c=1
20 main: r=5 m={\"a\": 1} i=0 s=\"a\" c=1
18 main: r=5 m={\"a\": 1} i=0 s=? c=1
20 main: r=5 m={\"a\": 1} i=0 s=? c=1
18 main: r=5 m={\"a\": 1} i=0 s=? c=1
21 main: r=5 m={\"a\": 1}
22 main: r=5 m={\"a\": 1}
";

/// Functions and blocks that end in every way. Every element of every array is 7 for as long as it
/// is there: until the `}` was run through, and what the function does not destroy also behind it.
const ENDS: &str = r#"#include <bits/stdc++.h>
using namespace std;
using V = vector<int>;
int one(int n) {
    V v(6, 7); pair<int, V> p = {7, v}; pair<int, int> q = {7, 7}; int& x = v[0];  // IN
    int s = x + n;
    return s;
}
V made(int n) {
    V v(6, 7), other(6, 7);  // IN
    vector<V> g = {{7, 7}, {7}};
    v[0] = other[n] + g[1][0] - 7;
    return v;
}
int kept(const V& a, V b) {
    static V always(6, 7);
    V v = always;  // IN
    int s = a[0] + b[0] + v[0];
    return s;
}
int inside(int n) {
    do {
        V v(6, 7);
        vector<V> g = {{7, 7}, {7}};  // IN
        n += v[0] + g[0][0] - 7;
        if (n > 10) return n;
    } while (true);
}
int heads(int n) {
    istringstream in("77 777");  // IN
    for (string s; in >> s;)
        n += s.size();
    map<string, int> m = {{string(20, '7'), 7}};
    for (auto [s, c] : m) {
        n += c;
    }
    return n;
}
int calls(int n) {
    auto f = [&](int x) {  // IN
        V v(6, 7); return v[0] + x;  // IN
    };
    auto g = [&](int x) { V v(6, 7); x += v[0]; return x; };  // IN
    n += f(1);
    n += g(1);
    return n;
}
int main() {
    V top(6, 7);  // MAIN
    int s = one(1);
    s += made(1)[0];
    s += kept(top, top);
    s += inside(1);
    s += heads(1);
    s += calls(1);
    return s == 0;
}
"#;

const ENDS_SHOW: &str = "\
5 one: n=1
6 one: n=1 v={7, 7, 7, 7, 7, 7} p=(7, {7, 7, 7, 7, 7, 7}) q=(7, 7) x=7
7 one: n=1 v={7, 7, 7, 7, 7, 7} p=(7, {7, 7, 7, 7, 7, 7}) q=(7, 7) x=7 s=8
8 one: n=1 v={7, 7, 7, 7, 7, 7} p=(7, {7, 7, 7, 7, 7, 7}) q=(7, 7) x=7 s=8
7 one: n=1 v=? p=? q=(7, 7) x=? s=8
10 made: n=1
14 made: n=1 v={7, 7, 7, 7, 7, 7} other={7, 7, 7, 7, 7, 7}
11 made: n=1 v={7, 7, 7, 7, 7, 7} other={7, 7, 7, 7, 7, 7}
14 made: n=1 v={7, 7, 7, 7, 7, 7} other={7, 7, 7, 7, 7, 7}
11 made: n=1 v={7, 7, 7, 7, 7, 7} other={7, 7, 7, 7, 7, 7}
12 made: n=1 v={7, 7, 7, 7, 7, 7} other={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
14 made: n=1 v={7, 7, 7, 7, 7, 7} other={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
13 made: n=1 v={7, 7, 7, 7, 7, 7} other=? g=?
17 kept: a={7, 7, 7, 7, 7, 7} b={7, 7, 7, 7, 7, 7} always={7, 7, 7, 7, 7, 7}
18 kept: a={7, 7, 7, 7, 7, 7} b={7, 7, 7, 7, 7, 7} always={7, 7, 7, 7, 7, 7} v={7, 7, 7, 7, 7, 7}
19 kept: a={7, 7, 7, 7, 7, 7} b={7, 7, 7, 7, 7, 7} always={7, 7, 7, 7, 7, 7} v={7, 7, 7, 7, 7, 7} s=21
20 kept: a={7, 7, 7, 7, 7, 7} b={7, 7, 7, 7, 7, 7} always={7, 7, 7, 7, 7, 7} v={7, 7, 7, 7, 7, 7} s=21
19 kept: a={7, 7, 7, 7, 7, 7} b={7, 7, 7, 7, 7, 7} always={7, 7, 7, 7, 7, 7} v=? s=21
20 kept: a={7, 7, 7, 7, 7, 7} b={7, 7, 7, 7, 7, 7} always={7, 7, 7, 7, 7, 7} v=? s=21
24 inside: n=1 v={7, 7, 7, 7, 7, 7}
25 inside: n=1 v={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
26 inside: n=8 v={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
27 inside: n=8 v={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
23 inside: n=8
28 inside: n=8 v={7, 7, 7, 7, 7, 7}
24 inside: n=8 v={7, 7, 7, 7, 7, 7}
28 inside: n=8 v={7, 7, 7, 7, 7, 7}
24 inside: n=8 v={7, 7, 7, 7, 7, 7}
25 inside: n=8 v={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
26 inside: n=15 v={7, 7, 7, 7, 7, 7} g=[2@0,0 0|2:7 7 / 1|1:7]
26 inside: n=15 v=? g=?
28 inside: n=15
30 heads: n=1
31 heads: n=1 in=unsupported
32 heads: n=1 in=unsupported s=\"77\"
31 heads: n=3 in=unsupported s=\"77\"
32 heads: n=3 in=unsupported s=\"777\"
31 heads: n=6 in=unsupported s=\"777\"
32 heads: n=6 in=unsupported s=\"777\"
38 heads: n=6 in=unsupported
33 heads: n=6 in=unsupported
38 heads: n=6 in=unsupported m=?
33 heads: n=6 in=unsupported m=?
34 heads: n=6 in=unsupported m={\"77777777777777777777\":…}
35 heads: n=6 in=unsupported m={\"77777777777777777777\":…} s=\"77777777777777777777\" c=7
36 heads: n=13 in=unsupported m={\"77777777777777777777\":…} s=\"77777777777777777777\" c=7
34 heads: n=13 in=unsupported m={\"77777777777777777777\":…} s=? c=7
36 heads: n=13 in=unsupported m={\"77777777777777777777\":…} s=? c=7
34 heads: n=13 in=unsupported m={\"77777777777777777777\":…} s=? c=7
37 heads: n=13 in=unsupported m={\"77777777777777777777\":…}
38 heads: n=13 in=unsupported m={\"77777777777777777777\":…}
37 heads: n=13 in=unsupported m=?
41 operator: x=1
41 operator: x=1
42 operator: x=1 v={7, 7, 7, 7, 7, 7}
41 operator: x=1 v=?
42 operator: x=1
45 calls: n=9 f=unsupported g=unsupported
43 operator: x=1 v=?
43 operator: x=1 v=?
46 calls: n=17 f=unsupported g=unsupported
47 calls: n=17 f=unsupported g=unsupported
";

/// References and the names for the parts of a pair, around loops that make and destroy a `vector` or
/// a `string` of their own each time.
const AROUND: &str = r#"#include <bits/stdc++.h>
#define rep(i, n) for (int i = 0; i < (int)(n); ++i)
using namespace std;
int main() {
    vector<vector<int>> dp(3, vector<int>(2, 1));
    string s = "abc";
    map<string, int> cnt;
    rep(i, 2) {
        auto& cur = dp[i];
        auto& nxt = dp[i + 1];
        rep(j, 2) {
            vector<int> t(2, 7);
            nxt[j] = cur[j] + t[j];
        }
    }
    queue<pair<int, int>> q({{3, 4}});
    while (!q.empty()) {
        auto [x, y] = q.front();
        q.pop();
        rep(k, 2) {
            cnt[s.substr(k, 2)] += x + y;
        }
    }
    return cnt.empty();
}
"#;

/// What the loops of `AROUND` have at every stop from the first one on.
const AROUND_SHOW: &str = "\
8
9 i=0
10 i=0 cur={1, 1}
11 i=0 cur={1, 1} nxt={1, 1}
12 i=0 cur={1, 1} nxt={1, 1} j=0
13 i=0 cur={1, 1} nxt={1, 1} j=0 t={7, 7}
14 i=0 cur={1, 1} nxt={8, 1} j=0 t={7, 7}
11 i=0 cur={1, 1} nxt={8, 1} j=0
12 i=0 cur={1, 1} nxt={8, 1} j=1
13 i=0 cur={1, 1} nxt={8, 1} j=1 t={7, 7}
14 i=0 cur={1, 1} nxt={8, 8} j=1 t={7, 7}
11 i=0 cur={1, 1} nxt={8, 8} j=1
8 i=0
9 i=1
10 i=1 cur={8, 8}
11 i=1 cur={8, 8} nxt={1, 1}
12 i=1 cur={8, 8} nxt={1, 1} j=0
13 i=1 cur={8, 8} nxt={1, 1} j=0 t={7, 7}
14 i=1 cur={8, 8} nxt={15, 1} j=0 t={7, 7}
11 i=1 cur={8, 8} nxt={15, 1} j=0
12 i=1 cur={8, 8} nxt={15, 1} j=1
13 i=1 cur={8, 8} nxt={15, 1} j=1 t={7, 7}
14 i=1 cur={8, 8} nxt={15, 15} j=1 t={7, 7}
11 i=1 cur={8, 8} nxt={15, 15} j=1
8 i=1
16
17 q={(3, 4)}
18 q={(3, 4)}
19 q={(3, 4)} x=3 y=4
20 q={} x=3 y=4
21 q={} x=3 y=4 k=0
20 q={} x=3 y=4 k=0
21 q={} x=3 y=4 k=1
20 q={} x=3 y=4 k=1
17 q={}
24 q={}
25 q={}
";

/// Loops and blocks on one line that call a function, and what is there of `main` in every call.
const CALLS: &str = r#"#include <bits/stdc++.h>
#define rep(i, n) for (int i = 0; i < (int)(n); ++i)
using namespace std;
int seen = 0;
void visit(int a, int b) {
    seen += a + b;  // VISIT
}
int main() {
    int n = 2;
    vector<int> order = {3, 4};
    rep(i, n) visit(i, 0);
    rep(i, n) rep(j, n) if (i != j) visit(i, j);
    rep(i, n) { int x = i + 5; visit(x, i); }
    for (int v : {2, 0, 1}) visit(v, 0);
    for (int v : order) visit(v, 0);
    for (auto [p, q] : vector<pair<int, int>>{{1, 2}}) visit(p, q);
    int late = 1;
    return seen == late;
}
"#;

const CALLS_SHOW: [&str; 12] = [
    "i=0", "i=1", "i=0 j=1", "i=1 j=0", "i=0 x=5", "i=1 x=6", "v=2", "v=0", "v=1", "v=3", "v=4",
    "q=2 p=1",
];

/// Variables of a block with the names of those around it.
const NAMES: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    int x = 5;
    vector<int> v = {1, 2, 3};
    int sum = 0;
    for (int i = 0; i < 2; ++i) {
        sum += x;
        sum += v[i];
        int x = i + 100;
        vector<int> v(2, x);
        sum += x + v[0];
    }
    sum += x + v[0];
    return sum == 0;
}
"#;

/// The outer ones are there until the inner ones are declared, each time, and again behind the block.
const NAMES_SHOW: &str = "\
7 main: x=5 v={1, 2, 3} sum=0
8 main: x=5 v={1, 2, 3} sum=0 i=0
9 main: x=5 v={1, 2, 3} sum=5 i=0
10 main: x=5 v={1, 2, 3} sum=6 i=0
11 main: v={1, 2, 3} sum=6 i=0 x=100
12 main: sum=6 i=0 x=100 v={100, 100}
13 main: sum=206 i=0 x=100 v={100, 100}
7 main: x=5 v={1, 2, 3} sum=206 i=0
8 main: x=5 v={1, 2, 3} sum=206 i=1
9 main: x=5 v={1, 2, 3} sum=211 i=1
10 main: x=5 v={1, 2, 3} sum=213 i=1
11 main: v={1, 2, 3} sum=213 i=1 x=101
12 main: sum=213 i=1 x=101 v={101, 101}
13 main: sum=415 i=1 x=101 v={101, 101}
7 main: x=5 v={1, 2, 3} sum=415 i=1
14 main: x=5 v={1, 2, 3} sum=415
15 main: x=5 v={1, 2, 3} sum=421
16 main: x=5 v={1, 2, 3} sum=421
";

/// Functions that GDB calls by the same name.
const SAME: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    auto f = [&](int x) {
        vector<int> v(200, x);
        return v[0];  // F
    };
    auto g = [&](int x) {
        vector<int> v(200, x);
        return v[0];  // G
    };
    function<int(int)> h = [&](int x) {
        vector<int> v(200, x);
        return v[0];  // H
    };
    int s = 0;
    { struct A { int of(int x) { vector<int> v(200, x);
        return v[0]; } };  // A
        s += A().of(4); }
    { struct A { int of(int x) { vector<int> v(200, x);
        return v[0]; } };  // B
        s += A().of(5); }
    for (int i = 0; i < 2; ++i) {
        s += f(1);
        s += g(2);
        s += h(3);
    }
    return s == 0;
}
"#;

/// Arrays with more than two dimensions, and with nothing in them here and there.
const EMPTY: &str = r#"#include <bits/stdc++.h>
using namespace std;
template <class T> using V = vector<T>;
int main() {
    V<V<V<int>>> a = {{}, {{1, 2}, {3, 4}}, {{5, 6}}}, b = {{{}, {1, 2}}}, c = {{}, {}};
    V<V<V<V<int>>>> d = {{{{1}}}, {}, {{{3}}}}, e = {{}, {{}, {{4}, {}}}, {{}}, {{{5}}}};
    V<V<V<V<V<int>>>>> f = {{{{{1}}}, {}}, {}, {{}, {{}, {{2}, {3}}}}};
    return a.size() + b.size() + c.size() + d.size() + e.size() + f.size() == 0;  // EMPTY
}
"#;

/// A value of every sort. The modint is the one of ACL where g++ finds it.
const KINDS: &str = r##"#include <bits/stdc++.h>
#if __has_include(<atcoder/modint>)
#include <atcoder/modint>
#else
namespace atcoder {
template <int M, void* = nullptr> struct static_modint { static_modint(int v = 0) : _v(v) {} unsigned int _v; };
template <int I> struct dynamic_modint { dynamic_modint(int v = 0) : _v(v) {} static void set_mod(int) {} unsigned int _v; };
using modint998244353 = static_modint<998244353>;
using modint = dynamic_modint<-1>;
}
#endif
using namespace std;
struct Edge { int to; long long cost; };
enum Color { RED };
int main() {
    short h = -3; unsigned u = 4000000000; long long l = LLONG_MIN; unsigned long long m = ULLONG_MAX; __int128 w = (__int128)LLONG_MAX * 4;
    double d = 0.1, big = 1e18, none = NAN; float f = 2.5f; long double e = 1.0L / 3;
    bool ok = true; char c = 'x', q = '\'', esc = '\x1b'; string s = "a\"b\\\n\x1b[31m\xe3\x81\x82"; string far(500, 'y');
    pair<int, string> p = {1, "z"}; pair<int, pair<long long, char>> pp = {1, {2, 'c'}};
    atcoder::modint998244353 mint = 5; atcoder::modint::set_mod(7); atcoder::modint dyn = 5;
    vector<atcoder::modint998244353> ms = {1, 2}; vector<vector<atcoder::modint>> mt(2, vector<atcoder::modint>(1, 3));
    vector<int> empty; vector<double> ds = {1e9, -0.5}; vector<char> cs = {'a', '\n'}; vector<pair<int, int>> ps = {{1, 2}, {3, 4}};
    vector<bool> bits(70); bits[1] = bits[69] = true; vector<vector<bool>> seen(2, vector<bool>(3)); seen[1][2] = true;
    vector<string> board = {"..#", "", "\t#\xe3"}; vector<vector<char>> grid(2, vector<char>(3, '.')); grid[1][1] = 0;
    vector<vector<int>> g = {{1, 2, 3}, {}, {4}}, no; vector<vector<string>> words = {{"ab", "c"}};
    vector<vector<vector<int>>> d3(2, vector<vector<int>>(2, vector<int>(2, 7))); d3[0].clear(); d3[1][0] = {1};
    vector<vector<vector<vector<int>>>> d4(1, d3); vector<pair<int, vector<int>>> nested = {{1, {2, 3}}};
    int raw[3] = {}; array<int, 2> arr = {}; Edge edge{1, 2}; int* ptr = raw; map<int, int> mp; set<int> st; vector<Edge> edges; Color color = RED;
    auto [x, y] = p; int& ref = raw[0]; auto call = [&] { return x + ref; };
    return ok + call() + y.size() + arr[0] + edge.to + *ptr + color == 0;  // KINDS
}
"##;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_have_what_is_declared_on_every_line() {
    let _quiet = quiet();
    let bare = Bare::of(LINES);
    let mut watching = Watching::at(&bare, "", 5);
    let mut last = watching.values();
    let mut shown = String::new();
    let mut keys = Vec::new();
    while last.functions.len() == 2 {
        let line = watching.line();
        let [solve, main] = last.functions.as_slice() else {
            unreachable!("two");
        };
        assert!(main.is_main && !solve.is_main);
        assert_eq!(line_text(main), "main: n=2 a={5, 6}");
        let text = line_text(solve);
        let text = text.strip_prefix("solve: n=2 a={5, 6}").unwrap();
        writeln!(shown, "{line}{text}").unwrap();
        keys.extend(
            (solve.variables.iter())
                .filter(|known| known.name == "v")
                .map(|known| (text_of(known), known.key.clone())),
        );
        assert!(watching.step("next"));
        last = watching.next_values(&last);
    }
    assert_eq!(agreed(&shown, LINES_SHOW), LINES_SHOW);
    // The two that are called `v` are told apart, and each of them is the same one everywhere.
    let [outer, inner] =
        ["{1, 1, 1}", "{4}"].map(|text| &keys.iter().find(|known| known.0 == text).unwrap().1);
    assert_ne!(outer, inner);
    for (text, key) in &keys {
        assert_eq!(key, if text == "{4}" { inner } else { outer });
    }

    // After the end of `main`, nothing of the program is there. That is no failure.
    for line in [48, 49] {
        assert_eq!(watching.line(), line);
        assert_eq!(all_text(&last), "main: n=2 a={5, 6} s=164");
        assert!(watching.step("next"));
        last = watching.next_values(&last);
    }
    assert!(last.functions.is_empty() && !last.is_too_deep, "{last:?}");
    while watching.step("next") {}
    until("the end", SOON, || {
        (status(&watching.store) == Some(ValuesStatus::Exited)).then_some(())
    });
    assert_eq!(watching.snapshot().reading, Reading::Nothing);
}

/// `shown`, with `?` for every value that `wanted` has one for: a value without a meaning, as that of
/// a variable that was destroyed already, can be anything. Everything else has to be the same.
fn agreed(shown: &str, wanted: &str) -> String {
    fn agrees(line: &str, wanted: &str) -> bool {
        let mut parts = wanted.split("=?").collect::<Vec<_>>();
        let last = parts.pop().unwrap();
        let mut rest = line;
        for (at, part) in parts.iter().enumerate() {
            match rest.find(&format!("{part}=")) {
                Some(found) if at > 0 || found == 0 => rest = &rest[found + part.len() + 1..],
                _ => return false,
            }
        }
        if parts.is_empty() {
            rest == last
        } else {
            rest.ends_with(last)
        }
    }
    let wanted = wanted.lines().chain(std::iter::repeat(""));
    let lines = shown.lines().zip(wanted);
    lines
        .map(|(line, wanted)| format!("{}\n", if agrees(line, wanted) { wanted } else { line }))
        .collect()
}

/// Steps through `source` from its line `from` on until the program has ended, with a stop on every
/// line that says so. What is there at every stop, after its line.
fn steps(source: &str, from: u32) -> String {
    let bare = Bare::of(source);
    let mut watching = Watching::at(&bare, "", from);
    let lines = (1..)
        .zip(source.lines())
        .filter(|(_, line)| line.ends_with("// IN"));
    let lines = lines.map(|(number, _)| json!({"line": number}));
    let set = json!({"source": {"path": bare.root.join("A.cpp")},
                     "breakpoints": lines.collect::<Vec<Value>>()});
    watching.stopped.dap.request("setBreakpoints", set);
    let mut last = watching.values();
    let mut shown = String::new();
    while let Some(function) = last.functions.first() {
        writeln!(shown, "{} {}", watching.line(), line_text(function)).unwrap();
        assert!(watching.step("next"));
        last = watching.next_values(&last);
    }
    shown
}

/// A loop that begins on the line of another one has its counter as every other loop.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_have_the_counters_of_loops_on_one_line() {
    let _quiet = quiet();
    let shown = steps(ONE_LINE, 6);
    assert_eq!(agreed(&shown, ONE_LINE_SHOW), ONE_LINE_SHOW);
}

/// What is not destroyed keeps its value: at the `}`, in the head of a loop, and beside what is
/// destroyed already, whose value can be anything.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_stay_until_they_are_destroyed() {
    let _quiet = quiet();
    let shown = steps(ENDS, line_in(ENDS, "MAIN"));
    let shown = shown.lines().filter(|line| !line.contains(" main: "));
    let shown = shown.map(|line| format!("{line}\n")).collect::<String>();
    assert_eq!(agreed(&shown, ENDS_SHOW), ENDS_SHOW);
}

/// What an inner loop destroys takes nothing from the block around it, however often its head comes
/// again.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_stay_while_a_loop_inside_goes_on() {
    let _quiet = quiet();
    let mut shown = String::new();
    let mut counts = Vec::new();
    for line in steps(AROUND, 8).lines() {
        let (number, rest) = line.split_once(" main: dp=[").unwrap();
        let rest = rest.split_once("] s=\"abc\" cnt={").unwrap().1;
        let (count, rest) = rest.split_once('}').unwrap();
        writeln!(shown, "{number}{rest}").unwrap();
        counts.push(count.to_owned());
    }
    assert_eq!(shown, AROUND_SHOW);
    counts.dedup();
    assert_eq!(counts, ["", r#""ab": 7"#, r#""ab": 7, "bc": 7"#]);
}

/// A whole loop on one line is one place for GDB. In the function that it calls, the variables of the
/// loop are there with the values that the function got.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_a_loop_on_one_line_are_there_in_the_functions_it_calls() {
    let _quiet = quiet();
    let bare = Bare::of(CALLS);
    let mut watching = Watching::at(&bare, "", line_in(CALLS, "VISIT"));
    let mut last = watching.values();
    for (at, wanted) in CALLS_SHOW.iter().enumerate() {
        if at > 0 {
            assert!(watching.step("continue"), "{wanted}");
            last = watching.next_values(&last);
        }
        let wanted = format!("main: n=2 order={{3, 4}} {wanted}");
        assert_eq!(line_text(&last.functions[1]), wanted);
    }
    assert!(!watching.step("continue"));
}

/// An inner variable hides an outer one of the same name, but not before it is declared.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_an_outer_variable_stay_until_an_inner_one_has_its_name() {
    let _quiet = quiet();
    assert_eq!(steps(NAMES, 7), NAMES_SHOW);
}

/// Lambdas and functions of local classes can have the same name. Each has its own variables, and what
/// is selected and where it is shown stay with them, also in the next run.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_functions_with_the_same_name_are_told_apart() {
    let _quiet = quiet();
    let bare = Bare::of(SAME);
    let places = ["A", "B", "F", "G", "H"];
    let lines = places.map(|place| line_in(SAME, place));
    let mut runs = Vec::new();
    for _ in 0..2 {
        let mut watching = Watching::at(&bare, "", lines[0]);
        let all = lines.map(|line| json!({"line": line}));
        let set = json!({"source": {"path": bare.root.join("A.cpp")}, "breakpoints": all});
        watching.stopped.dap.request("setBreakpoints", set);
        let mut keys = Vec::new();
        let mut last = watching.values();
        for (turn, place) in [0, 1, 2, 3, 4, 2, 3, 4].into_iter().enumerate() {
            assert_eq!(watching.line(), i64::from(lines[place]));
            let x = [4, 5, 1, 2, 3][place].to_string();
            assert_eq!(shown(&last, 0, "x"), x, "{last:?}");
            let known = named(&last, 0, "v");
            let Shown::Row { first, cells, .. } = &known.value else {
                panic!("{last:?}");
            };
            assert_eq!(cells[0], x);
            // Nobody has moved it at the first stop in this function, and it stays then.
            let column = 10 * (place as u64 + 1);
            assert_eq!(*first, if turn < 5 { 0 } else { column });
            if turn < 5 {
                let key = known.key.clone();
                assert!(!keys.contains(&key), "{key:?} of {place}");
                keys.push(key.clone());
                last = watching.show(|view| {
                    view.parts.insert(key, part(0, column));
                });
            } else {
                assert_eq!(known.key, keys[place]);
            }
            if turn < 7 {
                assert!(watching.step("continue"));
                last = watching.next_values(&last);
            }
        }
        runs.push(keys);
    }
    assert_eq!(runs[0], runs[1]);
}

/// An array without elements has no rows, and the ones after it keep their numbers.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_keep_their_indices_behind_empty_arrays() {
    let _quiet = quiet();
    let bare = Bare::of(EMPTY);
    let mut watching = Watching::at(&bare, "", line_in(EMPTY, "EMPTY"));
    let arrays: [(&str, &[&str]); 6] = [
        ("a", &["1.0|2:1 2", "1.1|2:3 4", "2.0|2:5 6"]),
        ("b", &["0.0|0:", "0.1|2:1 2"]),
        ("c", &[]),
        ("d", &["0.0.0|1:1", "2.0.0|1:3"]),
        ("e", &["1.1.0|1:4", "1.1.1|0:", "3.0.0|1:5"]),
        ("f", &["0.0.0.0|1:1", "2.1.1.0|1:2", "2.1.1.1|1:3"]),
    ];
    // From every row on. All of them fit, so the first ones come before the wanted one.
    for first in 0..4 {
        let values = watching.values();
        let places = arrays.map(|(name, _)| (named(&values, 0, name).key.clone(), first));
        let values = watching.show(|view| {
            view.parts = (places.into_iter())
                .map(|(key, first)| (key, part(first, 0)))
                .collect();
        });
        for (name, rows) in arrays {
            let expected = format!("[{}@0,0 {}]", rows.len(), rows.join(" / "));
            assert_eq!(shown(&values, 0, name), expected, "{name} from {first}");
        }
        // One or two rows at a time.
        for most in 1..3 {
            let values = watching.show(|view| {
                for part in view.parts.values_mut() {
                    part.rows = most;
                }
            });
            for (name, rows) in arrays {
                let most = usize::from(most).min(rows.len());
                let first = (first as usize).min(rows.len() - most);
                let expected = rows[first..first + most].join(" / ");
                let expected = format!("[{}@{first},0 {expected}]", rows.len());
                assert_eq!(shown(&values, 0, name), expected, "{name} from {first}");
            }
        }
    }
}

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_have_the_form_of_the_debug_header() {
    let _quiet = quiet();
    let bare = Bare::of(KINDS);
    let watching = Watching::at(&bare, "", line_in(KINDS, "KINDS"));
    let values = watching.values();
    let [main] = values.functions.as_slice() else {
        panic!("{values:?}");
    };
    assert!(main.is_main);
    let far = format!("\"{}…", "y".repeat(58));
    let bits = format!("{{0, 1{}}}@0 of 70", ", 0".repeat(19));
    let expected = [
        ("h", "-3"),
        ("u", "4000000000"),
        ("l", "-9223372036854775808"),
        ("m", "18446744073709551615"),
        ("w", "36893488147419103228"),
        ("d", "0.1"),
        ("big", "1e+18"),
        ("none", "nan"),
        ("f", "2.5"),
        ("e", "0.333333"),
        ("ok", "true"),
        ("c", "'x'"),
        ("q", r"'\''"),
        ("esc", r"'\x1b'"),
        ("s", r#""a\"b\\\n\x1b[31mあ""#),
        ("far", &far),
        ("p", r#"(1, "z")"#),
        ("pp", "(1, (2, 'c'))"),
        ("mint", "5"),
        ("dyn", "5"),
        ("ms", "{1, 2}"),
        ("mt", "[2@0,0 0|1:3 / 1|1:3]"),
        ("empty", "{}"),
        ("ds", "{1e+09, -0.5}"),
        ("cs", r"{'a', '\n'}"),
        ("ps", "{(1, 2), (3, 4)}"),
        ("bits", &bits),
        ("seen", "[2@0,0 0|3:0 0 0 / 1|3:0 0 1]"),
        ("board", "#[3@0,0 0|3:..# / 1|0: / 2|3:·#·]"),
        ("grid", "#[2@0,0 0|3:... / 1|3:.·.]"),
        ("g", "[3@0,0 0|3:1 2 3 / 1|0: / 2|1:4]"),
        ("no", "[0@0,0 ]"),
        ("words", r#"[1@0,0 0|2:"ab" "c"]"#),
        ("d3", "[2@0,0 1.0|1:1 / 1.1|2:7 7]"),
        ("d4", "[2@0,0 0.1.0|1:1 / 0.1.1|2:7 7]"),
        ("nested", "{(1, {2, 3})}"),
        ("raw", "{0, 0, 0}"),
        ("arr", "{0, 0}"),
        ("edge", "unsupported"),
        ("ptr", "unsupported"),
        ("mp", "{}"),
        ("st", "{}"),
        ("edges", "unsupported"),
        ("color", "unsupported"),
        ("x", "1"),
        ("y", "\"z\""),
        ("ref", "0"),
        ("call", "unsupported"),
    ];
    let shown = (main.variables.iter()).map(|known| (known.name.as_str(), text_of(known)));
    let shown = shown.collect::<Vec<_>>();
    let shown = shown.iter().map(|(name, text)| (*name, text.as_str()));
    assert_eq!(shown.collect::<Vec<_>>(), expected);
}

/// Large arrays, and a loop.
const LARGE: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    vector<int> a(200000); iota(a.begin(), a.end(), 0);
    vector<vector<int>> grid(1000, vector<int>(1000));
    for (int r = 0; r < 1000; ++r) iota(grid[r].begin(), grid[r].end(), r * 1000);
    vector<vector<vector<int>>> deep(100000, vector<vector<int>>(2, vector<int>(2, 7)));
    vector<string> board(300, string(300, '.')); board[299][299] = '#';
    map<int, int> counts; for (int r = 0; r < 1000; ++r) counts[r] = r;
    long long sum = 0;
    for (int i = 0; i < 1000; ++i) {
        sum += a[i];  // LOOP
    }
    return sum == 0;
}
"#;

/// The program stands while atc asks for other parts of its arrays, many times. The answer is always
/// for the last question, and the limits are those of one reading.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_large_arrays_follow_the_view_at_one_stop() {
    let mut asking = Asking::new("gdb_values_of_large_arrays_follow_the_view_at_one_stop");
    let _quiet = quiet();
    let bare = Bare::of(LARGE);
    let mut watching = Watching::at(&bare, "", line_in(LARGE, "LOOP"));
    let check_counts = |answer: &Answer<'_>| {
        if let Some(value) = answer.value(0, "counts") {
            let counts = (0..21).map(|r| format!("{r}: {r}")).collect::<Vec<_>>();
            assert_eq!(text(value), format!("{{{}}}@0 of 1000", counts.join(", ")));
        }
    };
    let values = watching.ask(&mut asking, |_| {}, check_counts);
    let key = |name| named(&values, 0, name).key.clone();
    let [a, grid, deep, board] = ["a", "grid", "deep", "board"].map(key);
    let place = |at: u64| {
        BTreeMap::from([
            (a.clone(), part(0, at * 997 % 200_000)),
            (grid.clone(), part(at * 7 % 990, at * 3 % 979)),
            (deep.clone(), part(at * 991, 0)),
            (board.clone(), part(at % 290, at % 240)),
        ])
    };
    let check = |answer: &Answer<'_>, at: u64| {
        check_counts(answer);
        if let Some(value) = answer.value(0, "a") {
            let column = (at * 997 % 200_000).min(200_000 - 21);
            let Shown::Row { first, cells, .. } = value else {
                panic!("{value:?}");
            };
            assert_eq!(
                (*first, cells.len(), &cells[0]),
                (column, 21, &column.to_string())
            );
        }
        if let Some(value) = answer.value(0, "grid") {
            let Shown::Table { array, .. } = value else {
                panic!("{value:?}");
            };
            let (row, column) = (at * 7 % 990, at * 3 % 979);
            assert_eq!((array.first, array.column), (row, column));
            assert_eq!((array.total, array.rows.len()), (1000, 10));
            let content = array.rows[9].content.as_ref().unwrap();
            assert_eq!(
                content.cells[20],
                ((row + 9) * 1000 + column + 20).to_string()
            );
        }
        if let Some(value) = answer.value(0, "deep") {
            let Shown::Table { array, .. } = value else {
                panic!("{value:?}");
            };
            assert_eq!((array.total, array.is_whole), (200_000, true));
            let first = (at * 991).min(200_000 - 10);
            assert_eq!(array.first, first);
            assert_eq!(
                array.rows[0].indices,
                [first / 2, first % 2].map(Index::Number)
            );
        }
        if let Some(value) = answer.value(0, "board") {
            // Never as far as the only character that is another one.
            let (row, column) = (at % 290, at % 240);
            let rows = (row..row + 10).map(|row| format!("{row}|300:{}", ".".repeat(60)));
            let rows = rows.collect::<Vec<_>>().join(" / ");
            assert_eq!(text(value), format!("#[300@{row},{column} {rows}]"));
        }
    };

    // One after the other. Each reading begins its time anew: together they take many times 20 ms.
    for at in 0..200 {
        watching.ask(
            &mut asking,
            |view| view.parts = place(at),
            |answer| check(answer, at),
        );
    }
    // Without waiting for the answers.
    for at in 0..500 {
        watching.view.parts = place(at);
        watching.store.show(watching.view.clone(), Instant::now());
    }
    watching.ask(&mut asking, |_| {}, |answer| check(answer, 499));

    // Beyond the end, the last ones.
    let end = part(u64::MAX, u64::MAX);
    let last = (199_979..200_000).map(|number: u64| number.to_string());
    let last = last.collect::<Vec<_>>().join(", ");
    watching.ask(
        &mut asking,
        |view| {
            view.parts = [&a, &grid, &deep, &board]
                .map(|key| (key.clone(), end))
                .into();
        },
        |answer| {
            check_counts(answer);
            let text = |name| answer.value(0, name).map(text);
            if let Some(a) = text("a") {
                assert_eq!(a, format!("{{{last}}}@199979 of 200000"));
            }
            if let Some(grid) = text("grid") {
                assert!(grid.starts_with("[1000@990,979 990|1000:990979 "), "{grid}");
            }
            if let Some(deep) = text("deep") {
                assert!(deep.ends_with("/ 99999.1|2:7 7]"), "{deep}");
            }
            if let Some(board) = text("board") {
                let end = format!("/ 299|300:{}#]", ".".repeat(59));
                assert!(board.ends_with(&end), "{board}");
            }
        },
    );

    // Nothing is read while nothing is visible, and at once when it is again.
    watching.view.is_visible = false;
    watching.store.show(watching.view.clone(), Instant::now());
    assert!(watching.step("next"));
    until("the stop", SOON, || {
        let snapshot = watching.snapshot();
        assert!(!snapshot.is_answered || snapshot.reading != Reading::Nothing);
        (matches!(snapshot.status, ValuesStatus::Stopped(_))
            && snapshot.reading == Reading::Nothing)
            .then_some(())
    });
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(watching.snapshot().reading, Reading::Nothing);
    watching.ask(
        &mut asking,
        |view| view.is_visible = true,
        |answer| {
            if let Some(i) = answer.value(0, "i") {
                assert_eq!(text(i), "0");
            }
        },
    );
}

fn part(row: u64, column: u64) -> ArrayPart {
    ArrayPart {
        row,
        rows: 10,
        column: Some(column),
    }
}

/// Steps while the view changes all the time: no value of an earlier stop comes after one of a later
/// stop, and no stop waits for a reading. A Stop in the middle of that ends GDB as ever.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_never_go_back_while_the_program_steps_and_the_view_moves() {
    let _quiet = quiet();
    let bare = Bare::of(LARGE);
    let mut watching = Watching::at(&bare, "", line_in(LARGE, "LOOP"));
    let grid = named(&watching.values(), 0, "grid").key.clone();
    let (over, is_over) = mpsc::channel::<()>();
    let store = Arc::clone(&watching.store);
    let mut view = watching.view.clone();
    std::thread::scope(|scope| {
        let looks = scope.spawn(move || {
            let (mut last, mut seen) = (0, 0);
            // Faster than any key repeats, but slower than GDB answers: only the answer to the last
            // question counts. Until `over` is gone, also after a failure below.
            let pause = Duration::from_millis(5);
            while is_over.recv_timeout(pause) == Err(mpsc::RecvTimeoutError::Timeout) {
                seen += 1;
                view.parts = [(grid.clone(), part(seen % 900, seen % 700))].into();
                store.show(view.clone(), Instant::now());
                if let Some(ValuesSnapshot {
                    reading: Reading::Current(values),
                    ..
                }) = store.snapshot()
                {
                    let i = shown(&values, 0, "i").parse::<u32>().unwrap();
                    assert!(i >= last, "{i} after {last}");
                    last = i;
                }
            }
        });
        let over = over;
        let mut slowest = Duration::ZERO;
        for turn in 1..=100 {
            let asked = Instant::now();
            assert!(watching.step("continue"));
            slowest = slowest.max(asked.elapsed());
            until("the values of this turn", SOON, || {
                let Reading::Current(values) = watching.snapshot().reading else {
                    return None;
                };
                (shown(&values, 0, "i") == turn.to_string()).then_some(())
            });
        }
        eprintln!("the slowest step took {slowest:?}");
        assert!(slowest < Duration::from_secs(2), "{slowest:?}");

        let Stopped { dap, gdb, .. } = &mut watching.stopped;
        let asked = Instant::now();
        dap.send("disconnect", json!({"terminateDebuggee": true}));
        until("the end of GDB", SOON, || gdb.try_wait().unwrap());
        eprintln!("the end took {:?}", asked.elapsed());
        drop(over);
        looks.join().unwrap();
    });
    // GDB closed the pipes, and nothing of what they gave is left.
    until("the end of the pipes", SOON, || {
        let snapshot = watching.snapshot();
        let is_over = matches!(
            snapshot.status,
            ValuesStatus::Exited | ValuesStatus::Unavailable
        );
        (is_over && snapshot.reading == Reading::Nothing).then_some(())
    });
}

/// More than one reading gives, in both functions.
const MANY: &str = r#"#include <bits/stdc++.h>
using namespace std;
int work(int n) {
    vector<vector<int>> f0(n, vector<int>(300, 1)), f1 = f0, f2 = f0, f3 = f0; vector<int> small(3, 4);
    return f3[0][0] + small[0];  // WORK
}
int main() {
    int n = 45;
    vector<vector<int>> m0(n, vector<int>(300, 2)), m1 = m0, m2 = m0, m3 = m0;
    vector<string> b0(n, string(300, '0')), b1 = b0, b2 = b0, b3 = b0, b4 = b0;
    return work(n) + m3[0][0] + b4.size() == 0;
}
"#;

/// What is asked for first is there whatever stands before it, in both functions. What does not fit
/// takes nothing away from what is smaller, and boards do not count.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_the_selected_array_come_first() {
    let _quiet = quiet();
    let bare = Bare::of(MANY);
    let mut watching = Watching::at(&bare, "", line_in(MANY, "WORK"));
    watching.show(|view| view.size = ViewSize::of_area(600));
    // All rows of every array: 9,000 elements.
    let values = watching.values();
    let all = values.functions.iter().flat_map(|it| &it.variables);
    let all = all.map(|known| {
        (
            known.key.clone(),
            ArrayPart {
                rows: 45,
                ..part(0, 0)
            },
        )
    });
    let all = all.collect();
    watching.show(|view| view.parts = all);
    let names = ["f0", "f1", "f2", "f3", "m0", "m1", "m2", "m3"];
    let function = |name: &str| usize::from(name.starts_with('m'));
    let keys = |values: &Values| names.map(|name| named(values, function(name), name).key.clone());
    let keys = keys(&watching.values());
    for wanted in [
        &[][..],
        &[0],
        &[3],
        &[7],
        &[5, 2],
        &[7, 6, 5, 4],
        &[6, 0, 4, 1, 5, 2, 3, 7],
    ] {
        let values = watching.show(|view| {
            view.order = wanted.iter().map(|index| keys[*index].clone()).collect();
        });
        // Three of them fit in one reading: those that are wanted, and then the first ones.
        let mut order = wanted.to_vec();
        order.extend((0..names.len()).filter(|index| !wanted.contains(index)));
        for (place, index) in order.into_iter().enumerate() {
            let value = &named(&values, function(names[index]), names[index]).value;
            match value {
                Shown::Table { array, .. } if place < 3 => {
                    let is_whole = |row: &Row<Vec<String>>| {
                        (row.content.as_ref()).is_some_and(|content| content.cells.len() == 200)
                    };
                    assert_eq!((array.total, array.rows.len()), (45, 45));
                    assert!(array.rows.iter().all(is_whole));
                }
                Shown::LimitExceeded if place >= 3 => {}
                other => panic!("{} at {place} for {wanted:?}: {other:?}", names[index]),
            }
        }
        assert_eq!(shown(&values, 0, "small"), "{4, 4, 4}");
        assert_eq!(shown(&values, 1, "n"), "45");
        for board in ["b0", "b1", "b2", "b3", "b4"] {
            let Shown::Board(array) = &named(&values, 1, board).value else {
                panic!("{board}: {values:?}");
            };
            assert_eq!((array.total, array.rows.len()), (45, 45));
            for row in &array.rows {
                let content = row.content.as_ref().unwrap();
                assert_eq!((content.length, &content.cells), (300, &"0".repeat(300)));
            }
        }
    }
}

/// Memory that was used before, and vectors on it whose declaration goes on over several lines.
const GARBAGE: &str = r#"#include <bits/stdc++.h>
using namespace std;
__attribute__((noinline)) int fill(int k) {
    volatile unsigned long long junk[400];
    for (int i = 0; i < 400; ++i) junk[i] = k == 0 ? 0x10000ull * i : k == 1 ? (unsigned long long)&junk[i & ~7] + 24 * (i % 5) : k == 2 ? 0x7ff000000000ull + i * 4096 : (unsigned long long)&junk[0];
    return (int)junk[7];
}
int one(int v) { return v; }
__attribute__((noinline)) int made(int k) {
    int r = k;
    vector<vector<vector<int>>> c(
        one(2),
        vector<vector<int>>(one(2), vector<int>(3, k))
    );
    vector<string> d(
        one(2),
        string(3, 'x')
    );
    vector<pair<int, string>> f(
        one(1),
        make_pair(1, string(2, 'y'))
    );
    vector<bool> g(
        one(9),
        one(1)
    );
    r += c.size() + d.size() + f.size() + g.size();  // MADE
    return r;
}
// Memory that holds `words`, taken for a T whose constructor did not run. Each `id` has its own.
template <class T, int id> T &early(initializer_list<uintptr_t> words) {
    alignas(T) static uintptr_t memory[(sizeof(T) + 7) / 8];
    copy(words.begin(), words.end(), memory);
    return reinterpret_cast<T &>(memory);
}
using Text = string; using Row = vector<int>; using Grid = vector<Row>; using Cube = vector<Grid>;
__attribute__((noinline)) int torn() {
    static uintptr_t words[600];
    for (int i = 0; i < 600; ++i) words[i] = i % 3 ? 8 * i : 1;
    uintptr_t at = (uintptr_t)words, nowhere = 1ull << 40, most = 1ull << 32;
    static Row whole = {1, 2, 3};
    static array<array<uintptr_t, 3>, 3> rows;
    memcpy(&rows[0], &whole, 24); rows[1] = {nowhere, nowhere + 40, nowhere + 40}; rows[2] = {at + 8, at, at};
    uintptr_t begin = (uintptr_t)&rows;
    Row &backward = early<Row, 0>({at + 8, at, at}), &uneven = early<Row, 1>({at, at + 6, at + 8});
    Row &endless = early<Row, 2>({at, at + 2 * most, at + 2 * most}), &missing = early<Row, 3>({nowhere, nowhere + most, nowhere + most});
    Row &null = early<Row, 4>({0, 0, 64}), &odd = early<Row, 5>({at + 1, at + 5, at + 5});
    Grid &grid = early<Grid, 6>({at, at + 4800, at + 4800}), &partly = early<Grid, 7>({begin, begin + 72, begin + 72});
    Grid &wide = early<Grid, 8>({nowhere, nowhere + most, nowhere + most});
    Cube &cube = early<Cube, 9>({at, at + 4800, at + 4800}), &deep = early<Cube, 10>({nowhere, nowhere + most, nowhere + most});
    Text &text = early<Text, 11>({at, ~0ull}), &long_text = early<Text, 12>({at, most}), &no_text = early<Text, 13>({0, 5});
    vector<Text> &texts = early<vector<Text>, 14>({at, at + 4800, at + 4800});
    vector<bool> &bits = early<vector<bool>, 15>({at + 8, 0, at, 0, at}), &many = early<vector<bool>, 16>({nowhere, 0, nowhere + most, 63, 0});
    bool &flag = early<bool, 17>({77});
    int s = flag + (&backward != &uneven) + (&endless != &missing) + (&null != &odd) + (&grid != &partly) + (&wide != &grid);
    return s + (&cube != &deep) + (&text != &long_text) + (&no_text != &text) + texts.empty() + (&bits != &many);  // TORN
}
int main() {
    int s = torn();
    for (int k = 0; k < 4; ++k) {
        s += fill(k);  // FILL
        s += made(k);
    }
    return s == 1;
}
"#;

/// A vector that was not constructed yet has what the memory had before. Whatever that is, every
/// stop has an answer soon, and the value is right once the declaration is over.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_what_is_not_constructed_yet_do_no_harm() {
    let _quiet = quiet();
    let bare = Bare::of(GARBAGE);
    let mut watching = Watching::at(&bare, "", line_in(GARBAGE, "FILL"));
    let mut last = watching.values();
    let (mut unreadable, mut made) = (0, 0);
    loop {
        // Into `made`, but not into `fill` or the library.
        let line = watching.line();
        let is_call = line == i64::from(line_in(GARBAGE, "FILL")) + 1;
        if !watching.step(if is_call { "stepIn" } else { "next" }) {
            break;
        }
        if !last.functions.is_empty() && watching.line() == i64::from(line_in(GARBAGE, "MADE")) {
            last = watching.next_values(&last);
            let k = made;
            assert_eq!(
                line_text(&last.functions[0]),
                format!(
                    "made: k={k} r={k} c=[4@0,0 0.0|3:{k} {k} {k} / 0.1|3:{k} {k} {k} / \
                     1.0|3:{k} {k} {k} / 1.1|3:{k} {k} {k}] d=#[2@0,0 0|3:xxx / 1|3:xxx] \
                     f={{(1, \"yy\")}} g={{1, 1, 1, 1, 1, 1, 1, 1, 1}}"
                )
            );
            made += 1;
            continue;
        }
        last = watching.next_values(&last);
        unreadable += usize::from(all_text(&last).contains("unreadable"));
    }
    assert_eq!(made, 4);
    eprintln!("{unreadable} stops had something that could not be read");
    drop(watching);

    // Every kind of memory that was never a container, all of it at one stop.
    let mut watching = Watching::at(&bare, "", line_in(GARBAGE, "TORN"));
    let values = watching.values();
    for name in [
        "backward", "uneven", "endless", "missing", "null", "odd", "wide", "cube", "deep", "text",
        "no_text", "bits", "many",
    ] {
        assert_eq!(shown(&values, 0, name), "unreadable", "{name}");
    }
    // What can be read of them is there, and never more than is visible.
    let long = shown(&values, 0, "long_text");
    assert!(long.ends_with('…') && long.chars().count() == 60, "{long}");
    let partly = "[3@0,0 0|3:1 2 3 / 1|? / 2|?]";
    assert_eq!(shown(&values, 0, "partly"), partly);
    assert_eq!(shown(&values, 0, "whole"), "{1, 2, 3}");
    assert_eq!(shown(&values, 0, "flag"), "77");
    for name in ["grid", "texts"] {
        let text = shown(&values, 0, name);
        assert!(text.contains("|?"), "{name}: {text}");
    }
    // Again and again, also far behind the start.
    for at in 1..100 {
        let far = (values.functions[0].variables.iter())
            .map(|known| (known.key.clone(), part(at * at * at, at * at * at)))
            .collect();
        let values = watching.show(|view| view.parts = far);
        assert_eq!(shown(&values, 0, "cube"), "unreadable");
    }
}

/// Calls below calls, a thread beside the one that stops, and a constructor before `main`.
///
/// `main` goes on only once the other thread has run. The system tells a debugger of a new thread
/// first, and lets the thread run only after the debugger has answered, so GDB knows it from then on.
/// On a busy PC, `main` could otherwise come to its first stop before that. If the thread does not run
/// in time, the program says so and ends.
const PLACES: &str = r#"#include <bits/stdc++.h>
using namespace std;
struct Early { vector<int> held; Early() : held(2, 1) {
    int early = 1;
    held[0] = early; } } earlier;  // EARLY
int down(int d, vector<int>& a) {
    if (d == 0)
        return a[0];  // BOTTOM
    int x = d;
    return down(d - 1, a) + x;
}
int twice(int k) { return 2 * k; }
atomic<bool> other_runs = false;
void wait_for_other() {
    auto end = chrono::steady_clock::now() + chrono::seconds(10);
    while (!other_runs) {
        if (chrono::steady_clock::now() > end) {
            fputs("the other thread did not run in time", stderr);
            _Exit(9);
        }
        this_thread::sleep_for(chrono::milliseconds(1));
    }
}
int main() {
    atomic<bool> done = false;
    thread other([&] { other_runs = true; while (!done) this_thread::sleep_for(chrono::milliseconds(1)); });
    wait_for_other();
    vector<int> a = {1, 2, 3};
    int s = twice(1);
    for (int d : {1, 100, 127, 200, 5000}) s += down(d, a);
    done = true;
    other.join();
    return s == 0;
}
"#;

/// The program of `PLACES` at its stop before `main`, with the next ones at the end of its calls.
fn before_main(bare: &Bare) -> Watching {
    // Before `main`, the program may not run yet, and nothing of it is read.
    let mut watching = Watching::at(bare, "", line_in(PLACES, "EARLY"));
    assert_eq!(watching.answer(), Reading::Failed);
    let set = json!({"source": {"path": bare.root.join("A.cpp")},
                     "breakpoints": [{"line": line_in(PLACES, "BOTTOM")}]});
    watching.stopped.dap.request("setBreakpoints", set);
    watching
}

/// `main` is found below 127 calls, and below more atc hears that it was not looked for any further.
/// The editor may look at another thread, change a variable, or have a function called: the
/// variables are those of the thread that stopped, and they are read again.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_are_those_of_the_thread_that_stopped() {
    let mut asking = Asking::new("gdb_values_are_those_of_the_thread_that_stopped");
    let _quiet = quiet();
    let bare = Bare::of(PLACES);
    let mut watching = before_main(&bare);
    // `main` as the source has it: the sum of all calls before the one with this `d`.
    let whole = |s: &str, d: &str, answer: &Answer<'_>| {
        check_all(answer, &[("down", DOWN), ("main", &main_with(s, d))]);
        // Without it, the answer says why (`Answer::function`).
        assert!(answer.values.functions.len() < 2 || !answer.values.is_too_deep);
    };
    let first = |answer: &Answer<'_>| whole("2", "1", answer);
    let text = "down: d=0 a={1, 2, 3} || \
                main: done=unsupported other=unsupported a={1, 2, 3} s=2 d=1";
    let values = watching.ask_after(&mut asking, "continue", first);
    assert_eq!(all_text(&values), text);

    let threads = watching.stopped.dap.request("threads", json!({}));
    let threads = threads["body"]["threads"].as_array().unwrap().clone();
    let others = threads.iter().map(|thread| thread["id"].as_i64().unwrap());
    let others = others
        .filter(|id| *id != watching.stopped.thread)
        .collect::<Vec<_>>();
    assert!(!others.is_empty());
    for (turn, other) in others.into_iter().enumerate() {
        let trace = json!({"threadId": other});
        watching.stopped.dap.request("stackTrace", trace);
        let part = part(turn as u64 + 1, 0);
        let values = watching.ask(
            &mut asking,
            |view| view.parts = [(VariableKey::of("none"), part)].into(),
            first,
        );
        assert_eq!(all_text(&values), text);
    }

    // The editor changes a variable and calls a function.
    let values = watching.values();
    watching.evaluate("d = 0");
    let values = watching.ask_behind(&mut asking, &values, first);
    assert_eq!(all_text(&values), text);
    assert_eq!(watching.evaluate("twice(21)"), "42");
    let values = watching.ask_behind(&mut asking, &values, first);
    assert_eq!(all_text(&values), text);
    assert!(matches!(
        watching.snapshot().status,
        ValuesStatus::Stopped(_)
    ));

    // Below 100 calls, 127, 200, and 5,000. In the last two, `main` is rightly not there.
    for main in [Some(("4", "100")), Some(("5055", "127")), None, None] {
        let values = watching.ask_after(&mut asking, "continue", |answer| match main {
            Some((s, d)) => whole(s, d, answer),
            None => {
                check_all(answer, &[("down", DOWN)]);
                assert!(answer.values.is_too_deep);
            }
        });
        assert_eq!(values.is_too_deep, main.is_none());
        let functions = if main.is_some() { 2 } else { 1 };
        assert_eq!(values.functions.len(), functions);
        assert_eq!(line_text(&values.functions[0]), "down: d=0 a={1, 2, 3}");
    }
}

/// The test above with a thread that never says that it runs, and less time for it: the program does
/// not wait for ever, and the test fails with the reason.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_beside_a_thread_that_does_not_run_in_time_fail_with_the_reason() {
    let mut asking = Asking::new("a thread that does not run in time");
    let _quiet = quiet();
    let mut source = PLACES.to_owned();
    for (old, new) in [
        ("other_runs = true; ", ""),
        ("chrono::seconds(10)", "chrono::milliseconds(300)"),
    ] {
        assert_eq!(source.matches(old).count(), 1, "{old}");
        source = source.replace(old, new);
    }
    let bare = Bare::of(source);
    let mut watching = before_main(&bare);
    let nothing = |_: &Answer<'_>| unreachable!("there is no other stop");
    let asked = AssertUnwindSafe(|| watching.ask_after(&mut asking, "continue", nothing));
    let reason = catch_unwind(asked).expect_err("a failure");
    let reason = reason.downcast::<String>().unwrap();
    let wanted = "without another stop: the other thread did not run in time";
    assert!(reason.contains(wanted), "{reason}");
}

/// The variables of `down` in `PLACES` in its last call.
const DOWN: &[(&str, &str)] = &[("d", "0"), ("a", "{1, 2, 3}")];

/// Those of `main` in its loop.
fn main_with<'a>(s: &'a str, d: &'a str) -> [(&'a str, &'a str); 5] {
    [
        ("done", "unsupported"),
        ("other", "unsupported"),
        ("a", "{1, 2, 3}"),
        ("s", s),
        ("d", d),
    ]
}

/// How the tests above ask, with a GDB that reads as told: what stays missing fails, what is missing
/// once is asked for again, and a wrong value fails at once also if another one is missing beside it.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_are_missing_are_asked_for_again_and_wrong_ones_fail() {
    let _quiet = quiet();
    let bare = Bare::of(PLACES);
    let at = |core: &str, values: &str| {
        let hook = adapter::gdb_launch_hook_with_values(
            &format!("{VALUES_CORE}\n{core}"),
            &format!("{VALUES}\n{values}"),
        );
        Watching::with(&bare, &hook, "", line_in(PLACES, "BOTTOM"))
    };
    let check = |answer: &Answer<'_>| {
        check_all(answer, &[("down", DOWN), ("main", &main_with("2", "1"))]);
    };
    let fails = |watching: &mut Watching, asking: &mut Asking| {
        let asked = AssertUnwindSafe(|| watching.ask(asking, |_| {}, check));
        let reason = catch_unwind(asked).expect_err("a failure");
        *reason.downcast::<String>().unwrap()
    };
    // `a` of both functions never comes, and `d` of `down` is `d`.
    let without_a = |d: &str| {
        format!(
            "RIGHT = shown\n\n\ndef shown(function, key, known, reader):\n    \
             if known.name == 'a':\n        return LIMIT_EXCEEDED\n    \
             value = RIGHT(function, key, known, reader)\n    \
             return value if function.is_main else value.replace('\"0\"', '\"{d}\"')\n"
        )
    };

    let mut asking = Asking::new("a wrong value, and another one that is missing");
    let mut watching = at(&without_a("1"), "");
    let reason = fails(&mut watching, &mut asking);
    assert!(reason.contains("d of down("), "{reason}");
    assert!(!reason.contains("missing"), "{reason}");
    assert_eq!(asking.again, 0);
    drop(watching);

    let mut asking = Asking::new("values that never come");
    let mut watching = at(&without_a("0"), "");
    let reason = fails(&mut watching, &mut asking);
    assert!(reason.contains("still missing: a of down("), "{reason}");
    assert!(reason.contains(", a of main("), "{reason}");
    assert!(reason.contains("too often"), "{reason}");
    assert_eq!(asking.again, Patience::OF_A_TEST.times);
    // The same without that limit.
    let patience = Patience {
        times: u32::MAX,
        one: Duration::from_millis(300),
        ..Patience::OF_A_TEST
    };
    let mut asking = Asking::with("values that do not come for a time", patience);
    let reason = fails(&mut watching, &mut asking);
    assert!(reason.contains("still missing: a of down("), "{reason}");
    assert!(!reason.contains("too often"), "{reason}");
    assert!(asking.again > 0);
    drop(watching);

    // The search for `main` gives up the first time.
    let once = "FIND, LOOKS = find_frames, []\n\n\ndef find_frames():\n    \
                stopped, main, is_cut = FIND()\n    LOOKS.append(main)\n    \
                return (stopped, None, True) if len(LOOKS) == 1 else (stopped, main, is_cut)\n";
    let mut asking = Asking::new("main, which is missing once");
    let mut watching = at("", once);
    let values = watching.ask(&mut asking, |_| {}, check);
    assert_eq!(values.functions.len(), 2);
    assert!(!values.is_too_deep);
    assert!(asking.again >= 1);
}

/// Whatever is wrong with the text that reads the variables, the hook leaves its mark, and the program
/// is checked, stops, and runs to its end.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_cannot_be_read_change_nothing_else() {
    let _quiet = quiet();
    let bare = Bare::new();
    let broken = [
        "def start(",
        "raise SystemExit(3)",
        "start = None",
        "def start(*_):\n    raise KeyboardInterrupt",
        "import gdb\ndef start(*_):\n    gdb.events.nothing.connect(start)",
        // The pipes were never made.
        VALUES,
    ];
    for values in broken {
        let hook = adapter::gdb_launch_hook_with_values(VALUES_CORE, values);
        let mut stopped = Stopped::at_line(&bare, &hook, "plain\n", line_of("BREAK"), |_| {});
        stopped.dap.request("setBreakpoints", {
            json!({"source": {"path": bare.root.join("A.cpp")}, "breakpoints": []})
        });
        stopped.step("next");
        stopped
            .dap
            .send("continue", json!({"threadId": stopped.thread}));
        let exited = stopped.dap.event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{values}: {exited}");
        drop(stopped);
        assert_eq!(bare.file("out.txt"), "out plain 6\n");
        assert!(bare.record::<Failed>("failed").is_none(), "{values}");
    }

    // One that opens the pipes and then says something else ends the variables, and nothing more.
    let hook = adapter::gdb_launch_hook_with_values(
        VALUES_CORE,
        "import os\ndef start(view, values, _):\n    global held\n    held = [os.open(view, os.O_RDONLY), \
         os.open(values, os.O_WRONLY)]\n    os.write(held[1], b'{\"stopped\": \"many\"}\\n')",
    );
    let mut watching = Watching::with(&bare, &hook, "plain\n", line_of("BREAK"));
    until("the end of the variables", SOON, || {
        (status(&watching.store) == Some(ValuesStatus::Unavailable)).then_some(())
    });
    assert_eq!(watching.snapshot().reading, Reading::Nothing);
    while watching.step("continue") {}
    let exited = watching.stopped.dap.event("exited");
    assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
}

/// The same for the part that every debugger shares: the program starts, steps, goes on to its end,
/// and is stopped as ever. What cannot be read is told apart from the other variables.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_with_a_broken_shared_part_change_nothing_else() {
    fn assert_ends(bare: &Bare, mut stopped: Stopped) {
        let none = json!({"source": {"path": bare.root.join("A.cpp")}, "breakpoints": []});
        stopped.dap.request("setBreakpoints", none);
        stopped.step("next");
        let thread = json!({"threadId": stopped.thread});
        stopped.dap.send("continue", thread);
        let exited = stopped.dap.event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
        drop(stopped);
        assert_eq!(bare.file("out.txt"), "out plain 6\n");
        assert!(bare.record::<Failed>("failed").is_none());
    }
    fn assert_stops(mut stopped: Stopped) {
        let end = json!({"terminateDebuggee": true});
        stopped.dap.send("disconnect", end);
        until("the end of GDB", SOON, || stopped.gdb.try_wait().unwrap());
        assert!(stopped.program.wait(WAIT).unwrap(), "the program goes on");
    }

    let _quiet = quiet();
    let bare = Bare::new();
    let line = line_of("BREAK");

    // It cannot be loaded: a mistake, an error, and what only a newer Python knows.
    for (core, error) in [
        ("def form_of(", "(atc-values-core, line 1)"),
        ("lazy import json", "(atc-values-core, line 1)"),
        ("raise SystemExit('no start')", "no start"),
        ("import no_such_module", "No module named 'no_such_module'"),
    ] {
        let hook = adapter::gdb_launch_hook_with_values(core, VALUES);
        let start = || Stopped::at_line(&bare, &hook, "plain\n", line, |_| {});
        let mut stopped = start();
        stopped.assert_told("atc: no variables are shown: ");
        stopped.assert_told(error);
        assert_ends(&bare, stopped);
        assert_stops(start());
    }

    // It can be loaded, but lacks everything, or fails at every reading, or for one type.
    let with = |place: &str, added: &str| {
        assert_eq!(VALUES_CORE.matches(place).count(), 1, "{place}");
        VALUES_CORE.replace(place, &format!("{place}{added}"))
    };
    let every_reading = with(
        "    def answer(self, layer, view, of):\n",
        "        raise ValueError(\"no reading\")\n",
    );
    let one_type = with(
        "def make_library_form(kind):\n",
        "    if kind.name.startswith(\"std::vector<\"):\n        raise ValueError(\"no vector\")\n",
    );
    for (core, expected) in [
        (String::new(), None),
        (every_reading, Some(false)),
        (one_type, Some(true)),
    ] {
        let hook = adapter::gdb_launch_hook_with_values(&core, VALUES);
        let start = || Watching::with(&bare, &hook, "plain\n", line);
        let assert_told = |watching: &Watching| match expected {
            None => {
                until("the end of the variables", SOON, || {
                    (status(&watching.store) == Some(ValuesStatus::Unavailable)).then_some(())
                });
                assert_eq!(watching.snapshot().reading, Reading::Nothing);
            }
            Some(false) => assert_eq!(watching.answer(), Reading::Failed),
            Some(true) => {
                let values = watching.values();
                assert_eq!(shown(&values, 0, "numbers"), "unreadable");
                assert_eq!(shown(&values, 0, "command"), "\"plain\"");
                assert_eq!(shown(&values, 0, "unique"), "{5, 6}");
            }
        };
        let mut watching = start();
        assert_told(&watching);
        assert!(watching.step("next"));
        assert_told(&watching);
        assert_ends(&bare, watching.stopped);
        drop(watching.pipes); // The next ones have the same names.
        let watching = start();
        assert_told(&watching);
        assert_stops(watching.stopped);
    }
}

/// The whole way in a session of the product: its owner makes the pipes and looks at who opened them,
/// what the front end shows reaches GDB in every run, also after a Restart, and nothing is left at
/// the end.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_come_in_every_run_of_a_session() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("exit7");
    assert!(session.handle().values().is_none());
    session.handle().show_values(ValuesView {
        is_visible: true,
        size: ViewSize::of_area(60),
        ..ValuesView::default()
    });
    session.claim();
    let values = |session: &Session<'_>, generation| {
        until("the values", SOON, || {
            let snapshot = session.handle().values()?;
            assert_eq!(snapshot.generation, ExecutionGeneration(generation));
            match snapshot.reading {
                Reading::Current(values) => Some(values),
                _ => None,
            }
        })
    };
    let mut first = session.adapter();
    session.launch(&mut first, &[line_of("BREAK")]);
    first.stopped_at(line_of("BREAK"));
    let of_first = values(&session, 1);
    assert!(all_text(&of_first).starts_with("main: command=\"exit7\" numbers={1, 2, 3} "));
    session.restart(&mut first);

    let mut second = session.adapter();
    session.launch(&mut second, &[line_of("BREAK")]);
    let stopped = second.stopped_at(line_of("BREAK"));
    let of_second = values(&session, 2);
    // The same variables, with the same keys.
    assert_eq!(of_second, of_first);
    second.set_breakpoints(&machine.tool_contest(), &[]);
    second.proceed(stopped["body"]["threadId"].as_i64().unwrap());
    assert_eq!(session.run_to_end(&mut second), 7);
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.kind, EndKind::RuntimeError { exit_code: 7 });
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(session.handle().values().is_none());
    session.assert_removed();
}

/// Variables in memory and one in a register, and arrays with rows of any length.
const CHANGES: &str = r##"#include <bits/stdc++.h>
using namespace std;
struct Pair { int a, b; };
int count_of(vector<int>& a) {
    static int inner = 1;
    return a.size() + inner;
}
int main() {
    int n = 1;
    register int held asm("ebx") = 7;
    vector<int> a(300, 5);
    vector<vector<int>> dp(200, vector<int>(200, 3)), G(50);
    for (int i = 0; i < 50; ++i) for (int j = 0; j <= i % 40; ++j) G[i].push_back(i * 100 + j);
    vector<string> board = {"..#", "#"}, wide(1000, string(1200, '.'));
    n += held + count_of(a) + dp[0][0];  // CHANGES
    held += n;
    return n == 0;
}
"##;

/// The user changes a value in VS Code while the program stands. The new one comes without any other
/// question: nothing is scrolled, and the program does not go on.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_the_editor_changes_come_by_themselves() {
    let _quiet = quiet();
    let bare = Bare::of(CHANGES);
    let mut watching = Watching::at(&bare, "", line_in(CHANGES, "CHANGES"));
    let values = watching.values();
    assert_eq!(shown(&values, 0, "n"), "1");
    // Nothing is told of one that is in a register, so nothing old can be there either.
    assert_eq!(shown(&values, 0, "held"), "unreadable");
    let number = watching.snapshot().answer_to;
    let changed = |watching: &Watching, name: &str, wanted: &str| {
        until("the new value", SOON, || {
            let snapshot = watching.snapshot();
            assert!(matches!(snapshot.status, ValuesStatus::Stopped(_)));
            assert_eq!(
                snapshot.answer_to, number,
                "the answer to the same question"
            );
            let Reading::Current(values) = snapshot.reading else {
                panic!("{snapshot:?}");
            };
            shown(&values, 0, name).contains(wanted).then_some(())
        });
    };
    watching.set_variable("n", "42");
    changed(&watching, "n", "42");
    watching.evaluate("n = 43");
    changed(&watching, "n", "43");
    watching.evaluate("*a._M_impl._M_start = 77");
    changed(&watching, "a", "{77, 5, ");
    watching.evaluate("*dp._M_impl._M_start[0]._M_impl._M_start = 88");
    changed(&watching, "dp", "0|200:88 3 ");
    watching.evaluate("held = 9");
    watching.set_variable("n", "44");
    changed(&watching, "n", "44");
    changed(&watching, "held", "unreadable");
}

/// The view moves all the time while the values change at one stop: whoever saw a new value never
/// sees an older one again, whichever question it is the answer to.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_never_go_back_at_one_stop() {
    let _quiet = quiet();
    let bare = Bare::of(CHANGES);
    let mut watching = Watching::at(&bare, "", line_in(CHANGES, "CHANGES"));
    let dp = named(&watching.values(), 0, "dp").key.clone();
    let (over, is_over) = mpsc::channel::<()>();
    let store = Arc::clone(&watching.store);
    let mut view = watching.view.clone();
    std::thread::scope(|scope| {
        let looks = scope.spawn(move || {
            let (mut last, mut seen, mut earlier) = (0, 0, 0);
            let pause = Duration::from_millis(1);
            while is_over.recv_timeout(pause) == Err(mpsc::RecvTimeoutError::Timeout) {
                seen += 1;
                view.parts = [(dp.clone(), part(seen % 190, seen % 170))].into();
                let asked = store.show(view.clone(), Instant::now());
                let snapshot = store.snapshot().unwrap();
                let Reading::Current(values) = snapshot.reading else {
                    panic!("{snapshot:?}");
                };
                earlier += u32::from(snapshot.answer_to.unwrap().view < asked);
                let n = shown(&values, 0, "n").parse::<u32>().unwrap();
                assert!(n >= last, "{n} after {last}");
                last = n;
            }
            (last, earlier)
        });
        let over = over;
        for n in 2..=100 {
            watching.evaluate(&format!("n = {n}"));
        }
        until("the last value", SOON, || {
            let Reading::Current(values) = watching.snapshot().reading else {
                return None;
            };
            (shown(&values, 0, "n") == "100").then_some(())
        });
        std::thread::sleep(Duration::from_millis(50));
        drop(over);
        let (last, earlier) = looks.join().unwrap();
        assert_eq!(last, 100);
        assert!(earlier > 0, "answers to earlier questions were there");
    });
}

/// The keys stay when a line is added above, so that what was chosen for an array is still there in
/// the next session.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_have_the_same_keys_after_an_edit() {
    let _quiet = quiet();
    let keys = |source: &str| {
        let bare = Bare::of(source);
        let watching = Watching::at(&bare, "", line_in(source, "WORK"));
        let values = watching.values();
        let variables = values.functions.iter().flat_map(|it| &it.variables);
        let functions = values.functions.iter().map(|it| it.key.clone());
        (
            functions.collect::<Vec<_>>(),
            variables.map(|it| it.key.clone()).collect::<Vec<_>>(),
        )
    };
    let edited = MANY
        .replace(
            "int work(int n) {\n",
            "int work(int n) {\n    int more = 1; more += n;\n",
        )
        .replace("    int n = 45;\n", "    int n = 45;\n\n    n += 0;\n");
    let (before, after) = (keys(MANY), keys(&edited));
    assert_eq!(before.0, after.0);
    let after: Vec<_> = (after.1.into_iter())
        .filter(|key| before.1.contains(key))
        .collect();
    assert_eq!(before.1, after);
}

/// What is folded tells its size, and its elements are not touched: the memory of some is not there.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_that_are_folded_are_not_read() {
    let _quiet = quiet();
    let bare = Bare::of(GARBAGE);
    let mut watching = Watching::at(&bare, "", line_in(GARBAGE, "TORN"));
    let values = watching.values();
    let key = |name: &str| named(&values, 0, name).key.clone();
    let names = ["missing", "whole", "partly", "grid", "bits", "backward"];
    let folded = names.map(key).into();
    let functions = values.functions.len();
    assert_eq!(functions, 2);
    let values = watching.show(|view| view.folded = folded);
    for (name, expected) in names.into_iter().zip([
        "folded [Some(1073741824)]",
        "folded [Some(3)]",
        "folded [Some(3), None]",
        "folded [Some(200), None]",
        "unreadable",
        "unreadable",
    ]) {
        assert_eq!(shown(&values, 0, name), expected, "{name}");
    }
    // The others are as they were, and a function that is folded has nothing but its name.
    assert_eq!(shown(&values, 0, "flag"), "77");
    let (torn, count) = (
        values.functions[0].key.clone(),
        values.functions[0].variables.len(),
    );
    let values = watching.show(|view| view.folded_functions = [torn].into());
    assert_eq!(values.functions[0].folded, Some(count as u64));
    assert!(values.functions[0].variables.is_empty());
    assert_eq!(values.functions[1].folded, None);
    drop(watching);

    let bare = Bare::of(CHANGES);
    let mut watching = Watching::at(&bare, "", line_in(CHANGES, "CHANGES"));
    let values = watching.values();
    let all = (values.functions[0].variables.iter()).map(|known| known.key.clone());
    let all = all.collect();
    let values = watching.show(|view| view.folded = all);
    for (name, expected) in [
        ("n", "1"),
        ("a", "folded [Some(300)]"),
        ("dp", "folded [Some(200), Some(200)]"),
        ("G", "folded [Some(50), None]"),
        ("board", "folded [Some(2), None]"),
        ("wide", "folded [Some(1000), Some(1200)]"),
    ] {
        assert_eq!(shown(&values, 0, name), expected, "{name}");
    }
}

/// All rows of an array end with the longest one of all of them, wherever they are read, and one
/// array with too much text takes nothing away from the others.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_with_rows_of_any_length_have_one_end() {
    let mut asking = Asking::new("gdb_values_with_rows_of_any_length_have_one_end");
    let _quiet = quiet();
    let bare = Bare::of(CHANGES);
    let mut watching = Watching::at(&bare, "", line_in(CHANGES, "CHANGES"));
    let values = watching.values();
    let key = |name: &str| named(&values, 0, name).key.clone();
    let (g, board, wide) = (key("G"), key("board"), key("wide"));
    for row in [0, 17, 38, 45, 1000] {
        for column in [0, 7, 19, 30, 1000] {
            let check_g = |value: &Shown| {
                let Shown::Table { array, .. } = value else {
                    panic!("{value:?}");
                };
                let place = (row.min(40), column.min(40 - 21));
                assert_eq!((array.first, array.column), place);
                assert_eq!(
                    (array.longest, array.columns, array.rows.len()),
                    (40, 21, 10)
                );
                for (at, read) in array.rows.iter().enumerate() {
                    let index = place.0 + at as u64;
                    let content = read.content.as_ref().unwrap();
                    assert_eq!(content.length, index % 40 + 1);
                    let first = content.cells.first();
                    let expected =
                        (content.length > place.1).then(|| (index * 100 + place.1).to_string());
                    assert_eq!(first, expected.as_ref());
                }
            };
            watching.ask(
                &mut asking,
                |view| {
                    view.parts = [
                        (g.clone(), part(row, column)),
                        (board.clone(), part(0, column)),
                    ]
                    .into();
                },
                |answer| {
                    if let Some(value) = answer.value(0, "G") {
                        check_g(value);
                    }
                    if let Some(value) = answer.value(0, "board") {
                        let Shown::Board(array) = value else {
                            panic!("{value:?}");
                        };
                        assert_eq!((array.longest, array.column, array.columns), (3, 0, 3));
                    }
                },
            );
        }
    }

    // 1,000 rows of 1,200 characters are more than one message takes.
    let all = ArrayPart {
        rows: 1000,
        ..ArrayPart::default()
    };
    watching.ask(
        &mut asking,
        |view| {
            view.size = ViewSize::of_area(1200);
            view.parts = [(wide.clone(), all)].into();
            view.order = vec![wide.clone()];
        },
        |answer| {
            // Rightly not there, so it is not asked for again.
            assert_eq!(shown(answer.values, 0, "wide"), "over the limit");
            if let Some(n) = answer.value(0, "n") {
                assert_eq!(text(n), "1");
            }
            if let Some(dp) = answer.value(0, "dp").map(text) {
                assert!(dp.starts_with("[200@0,0 0|200:3 3 "), "{dp}");
            }
        },
    );
    // Most of them are not too many.
    let most = ArrayPart { rows: 700, ..all };
    watching.ask(
        &mut asking,
        |view| view.parts = [(wide, most)].into(),
        |answer| {
            if let Some(wide) = answer.value(0, "wide").map(text) {
                assert!(wide.starts_with("#[1000@0,0 0|1200:...."));
            }
        },
    );
}

/// Two arrays with 3 dimensions of which only one can be counted in the time that a stop has.
const DEEP: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    vector<vector<vector<int>>> x(300000, vector<vector<int>>(1, vector<int>(1, 1))), y = x;
    vector<int> a = {1, 2};
    int n = 3;
    return x[0][0][0] + y[0][0][0] + a[0] + n == 0;  // DEEP
}
"#;

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_values_of_two_deep_arrays_come_in_the_order_that_is_asked_for() {
    let _quiet = quiet();
    let bare = Bare::of(DEEP);
    let mut watching = Watching::at(&bare, "", line_in(DEEP, "DEEP"));
    let values = watching.values();
    let [x, y] = ["x", "y"].map(|name| named(&values, 0, name).key.clone());
    for (order, there, not_there) in [
        (vec![x.clone(), y.clone()], "x", "y"),
        (vec![y.clone(), x.clone()], "y", "x"),
        (vec![x], "x", "y"),
        (vec![y], "y", "x"),
    ] {
        let values = watching.show(|view| view.order = order);
        let text = shown(&values, 0, there);
        assert!(
            text.starts_with("[300000@0,0 0.0|1:1 / 1.0|1:1"),
            "{there}: {text}"
        );
        assert_eq!(shown(&values, 0, not_there), "over the limit");
        assert_eq!(shown(&values, 0, "a"), "{1, 2}");
        assert_eq!(shown(&values, 0, "n"), "3");
    }
}
