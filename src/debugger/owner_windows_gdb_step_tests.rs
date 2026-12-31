//! F10 on a loop that is written on one line (`adapter/gdb_step.py`), in the hook of the product and
//! with the variables of atc open, against a GDB with the same hook that steps itself.
//!
//! Those whose names start with `gdb_update_` are the ones to run when another version of GDB is to be
//! used (DBG1_WINDOWS_SPEC.md 22.6):
//!
//! ```text
//! cargo test --locked --all-features --bin atc gdb_update_ -- --ignored --test-threads=1
//! ```
//!
//! Each says which GDB ran, asked from the running process.

use super::*;

#[path = "owner_windows_gdb_step_programs.rs"]
mod programs;

/// The part for F10, as the hook of the product has it.
const STEPS: &str = include_str!("adapter/gdb_step.py");

/// The same hook without that part: GDB steps itself.
const GDB_STEPS: &str = "def start():\n    pass\n";

/// Counts what `gdb_step.py` does: why it left an F10 to GDB, or that it set marks (`MARKS`), and how
/// often the program came by a mark.
const COUNTED_STEPS: &str = r#"
chosen, passed = [], [0]
gdb.atc_chosen, gdb.atc_passed, gdb.atc_recursive = chosen, passed, recursive
gdb.atc_kept = kept
PREPARE, STOP = prepare, Mark.stop


def prepare():
    try:
        run = PREPARE()
    except Exception as error:
        chosen.append(str(error))
        raise
    chosen.append("marks")
    return run


def counted_stop(mark):
    passed[0] += 1
    return STOP(mark)


Mark.stop = counted_stop
"#;

/// Keeps what GDB tells atc: `running`, `stopped`, `exited`, or `values`.
const COUNTED_VALUES: &str = r#"
gdb.atc_told = told = []
TELL = Channel.tell


def counted_tell(self, state=None, values=None):
    told.append("values" if state is None else next(iter(state)))
    TELL(self, state, values)


Channel.tell = counted_tell
"#;

const MARKS: &str = "marks";

/// What everything above has counted, and the breakpoints that GDB has: those of the user with what
/// belongs to them, and where the internal ones are besides the one of the hook at `main`, and which
/// of those GDB did not remove when it was told to.
const STATE: &str = "python import gdb, json; print(json.dumps({'version': gdb.VERSION, \
    'user': [[b.number, b.enabled, b.condition, b.hit_count, b.ignore_count] \
             for b in gdb.breakpoints() if b.number > 0], \
    'internal': [b.location for b in gdb.breakpoints() \
                 if b.number < 0 and not b.location.endswith('main')], \
    'kept': [mark.location for mark in getattr(gdb, 'atc_kept', [])], \
    'chosen': getattr(gdb, 'atc_chosen', []), 'passed': getattr(gdb, 'atc_passed', [0])[0], \
    'recursive': len(getattr(gdb, 'atc_recursive', [])), \
    'told': getattr(gdb, 'atc_told', [])}))";

/// What Windows told GDB of last. `ONE_INSTRUCTION` says that one instruction ran, which is how GDB lets
/// a program go past a breakpoint; a breakpoint itself would be `0x80000003`.
const NOTICE: &str = "python import gdb; \
    print(hex(int(gdb.parse_and_eval('$_siginfo.ExceptionCode')) & 0xffffffff))";
const ONE_INSTRUCTION: &str = "0x80000004";

/// The hook of the product, counted, with `added` behind the part for F10.
fn product(added: &str) -> String {
    adapter::gdb_launch_hook_with_steps(
        &format!("{VALUES}\n{COUNTED_VALUES}"),
        &format!("{STEPS}\n{COUNTED_STEPS}\n{added}"),
    )
}

/// The same hook with GDB's own F10.
fn gdb_itself() -> String {
    adapter::gdb_launch_hook_with_steps(&format!("{VALUES}\n{COUNTED_VALUES}"), GDB_STEPS)
}

/// Lets GDB fail once when it is to run to the marks: before it lets the program run, or after it said
/// that the program runs, as with a breakpoint where there is no memory.
fn failing(is_running: bool) -> String {
    let fails = if is_running {
        "wrong = gdb.Breakpoint('*0x10', internal=True)
                try:
                    return real(command, *rest, **more)
                finally:
                    wrong.delete()"
    } else {
        "raise gdb.error('injected')"
    };
    format!(
        r#"
START, failures = start, [1]


def start():
    global own_step
    START()
    real = own_step

    def failing_step(command, *rest, **more):
        if command == "continue" and failures:
            failures.pop()
            if True:
                {fails}
        return real(command, *rest, **more)
    own_step = failing_step
"#
    )
}

/// Says which GDB runs, once: the file that its process has, and the version that it tells. No other
/// one may run in the tests of this process.
fn tell_gdb_of(process: &impl std::os::windows::io::AsRawHandle, version: &str) {
    use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
    static FIRST: std::sync::OnceLock<String> = std::sync::OnceLock::new();

    let mut buffer = [0_u16; 1024];
    let mut length = 1024;
    let handle = process.as_raw_handle();
    // SAFETY: the caller holds the handle, and the buffer has the length that is given.
    let found =
        unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &raw mut length) };
    assert_ne!(found, 0, "{}", io::Error::last_os_error());
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    let ran = format!("{path} {}", version.trim());
    let first = FIRST.get_or_init(|| {
        eprintln!("GDB that ran: {ran}");
        ran.clone()
    });
    assert_eq!(&ran, first);
}

/// As [`tell_gdb_of`], for the GDB of a session, which says itself which process it is. That process is
/// only looked at.
fn tell_gdb_of_session(id: &Value, version: &Value) {
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let id = u32::try_from(id.as_u64().unwrap()).unwrap();
    // SAFETY: the call takes no pointers.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
    assert!(!handle.is_null(), "{}", io::Error::last_os_error());
    // SAFETY: the handle is new and nobody else has it.
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    tell_gdb_of(&process, version.as_str().unwrap());
}

/// A stop as the editor hears of it.
#[derive(Debug, Clone, PartialEq)]
struct Stop {
    reason: String,
    breakpoints: Value,
}

impl Stopped {
    fn state(&mut self) -> Value {
        let told = self.run(STATE).unwrap();
        let state: Value = serde_json::from_str(&told.replace(['\r', '\n'], "")).unwrap();
        tell_gdb_of(&*self.gdb, state["version"].as_str().unwrap());
        state
    }

    fn send(&mut self, command: &str) -> i64 {
        let asked = json!({"threadId": self.thread});
        self.dap.send(command, asked)
    }

    /// The next stop, or `None` if the program ends or nothing comes within `limit`.
    fn stop_within(&mut self, limit: Duration) -> Option<Stop> {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if let Some(event) = self.dap.event_within("stopped", Duration::from_millis(1)) {
                let body = &event["body"];
                self.thread = body["threadId"].as_i64().unwrap();
                return Some(Stop {
                    reason: body["reason"].as_str().unwrap().to_owned(),
                    breakpoints: body["hitBreakpointIds"].clone(),
                });
            }
            if self.has_exited() {
                return None;
            }
        }
        None
    }

    fn has_exited(&self) -> bool {
        self.dap
            .events
            .iter()
            .any(|event| event["event"] == "exited")
    }

    /// The calls from the innermost one on.
    fn frames(&mut self) -> Vec<Value> {
        let trace = json!({"threadId": self.thread});
        let trace = self.dap.request("stackTrace", trace);
        let frames = trace["body"]["stackFrames"].as_array();
        frames.unwrap_or_else(|| panic!("{trace}")).clone()
    }

    /// What GDB and atc wrote for the user.
    fn output(&mut self) -> String {
        // What was written before the answer to this comes before it.
        self.dap.request("threads", json!({}));
        let events = self.dap.events.iter();
        let events = events.filter(|event| event["event"] == "output");
        events
            .filter_map(|event| event["body"]["output"].as_str())
            .collect()
    }

    /// The breakpoints of which the editor was told by themselves: why, and their numbers. It hears of
    /// the one that the hook has at `main` too, also with GDB's own F10.
    fn told_breakpoints(&self) -> Vec<(String, i64)> {
        let events = self.dap.events.iter();
        let events = events.filter(|event| event["event"] == "breakpoint");
        events
            .map(|event| {
                let body = &event["body"];
                let number = body["breakpoint"]["id"].as_i64().unwrap_or(0);
                (body["reason"].as_str().unwrap_or("?").to_owned(), number)
            })
            .collect()
    }
}

impl Watching {
    fn state(&mut self) -> Value {
        self.stopped.state()
    }

    /// What GDB told atc from message `from` on, once `count` of them are there.
    fn told_since(&mut self, from: usize, count: usize) -> Vec<String> {
        until("what GDB tells atc", SOON, || {
            let state = self.state();
            let told = state["told"].as_array().unwrap()[from..].iter();
            let told: Vec<_> = told.map(|one| one.as_str().unwrap().to_owned()).collect();
            (told.len() >= count).then_some(told)
        })
    }

    fn told(&mut self) -> usize {
        self.state()["told"].as_array().unwrap().len()
    }

    fn send(&mut self, command: &str) -> i64 {
        self.stopped.send(command)
    }

    fn stop_within(&mut self, limit: Duration) -> Option<Stop> {
        let stop = self.stopped.stop_within(limit);
        self.stops += u64::from(stop.is_some());
        stop
    }

    /// Presses the key for `command`, and the program stops again.
    fn press(&mut self, command: &str) -> Stop {
        self.send(command);
        let stop = self.stop_within(WAIT);
        stop.unwrap_or_else(|| panic!("no stop after {command}: {:?}", self.stopped.dap.events))
    }

    /// The program stopped once more by itself, after a pause and F5. That may be only because the
    /// notice that one instruction ran came late (DBG1_WINDOWS_SPEC.md 22.4), and with no mark left that
    /// could have stopped it, but for those that a test does not let GDB remove.
    fn assert_is_late_notice(&mut self) {
        let notice = self.stopped.run(NOTICE).unwrap();
        assert_eq!(notice.trim(), ONE_INSTRUCTION);
        let state = self.state();
        assert_eq!(state["internal"], state["kept"], "{state}");
    }

    /// F5 into something that takes long. After a pause, the program may stop there once more before it
    /// runs on (`assert_is_late_notice`), which counts as every stop. Whether it did.
    fn run_on(&mut self, is_paused: bool) -> bool {
        let from = self.told();
        self.send("continue");
        let limit = Duration::from_millis(400);
        let Some(stop) = self.stop_within(limit) else {
            return false;
        };
        assert!(is_paused, "{stop:?}");
        let told = self.told_since(from, 3);
        assert_eq!(told, ["running", "stopped", "values"]);
        self.assert_is_late_notice();
        self.send("continue");
        assert_eq!(self.stop_within(limit), None);
        true
    }

    /// The breakpoints of the user from now on.
    fn set_lines(&mut self, bare: &Bare, lines: &[u32]) {
        self.stopped.set(&(bare.root.join("A.cpp"), lines.to_vec()));
    }

    /// Where the program stands: the address, and how many calls there are.
    fn place(&mut self) -> (String, usize) {
        let frames = self.stopped.frames();
        let address = frames[0]["instructionPointerReference"].as_str().unwrap();
        (address.to_owned(), frames.len())
    }

    fn wait_for_status(&self, what: &str, is_it: impl Fn(ValuesStatus) -> bool) {
        until(what, SOON, || {
            status(&self.store).is_some_and(&is_it).then_some(())
        });
    }
}

// ---------------------------------------------------------------------------------------------
// The hook of the product and the variables together: what the plan had to know first.

/// A search with `std::function` whose line is in an outer loop of `k` rounds, and a function that is
/// called again and again from another line. Both come by the end of the line in other calls.
const SLOW: &str = r#"#include <bits/stdc++.h>
using namespace std;
vector<vector<vector<int>>> g;
long long total = 0;
int most = 0;
long long h(int i);
long long f(int n) {
    long long s = 0;
    if (n > 0)
        for (int i = 0; i < n; ++i) s += h(i); // CALLS
    return s; // CALLED
}
long long h(int i) {
    long long s = i;
    for (int k = 0; k < most; ++k)
        s += f(0) + 1;
    return s;
}
void search(int n, int k) {
    g.assign(n + 1, vector<vector<int>>(k));
    for (int i = 2; i <= n; ++i)
        g[i / 2][0].push_back(i);
    function<void(int)> dfs = [&](int v) {
        total += v;
        for (int c = 0; c < k; ++c) // ROUNDS
            for (int to : g[v][c]) dfs(to); // SEARCH
        total += 1;
    };
    dfs(1);
}
int main() {
    string command;
    int n, k;
    cin >> command >> n >> k;
    if (command == "search") search(n, k);
    most = n;
    if (command == "calls") total = f(3);
    cout << total << endl; // END
    return 0;
}
"#;

/// The marks stop the program at every call of a recursion, and atc hears of none of that: GDB tells
/// it of one stop, one start, and reads the variables once, as with its own F10.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_marks_ask_for_no_more_values_than_gdb_itself() {
    let _quiet = quiet();
    let bare = Bare::of(SLOW);
    let line = line_in(SLOW, "SEARCH");
    let mut told = Vec::new();
    for hook in [gdb_itself(), product("")] {
        let mut watching = Watching::with(&bare, &hook, "search 1500 1\n", line);
        watching.set_lines(&bare, &[]);
        let values = watching.values();
        watching.stopped.dap.events.clear();
        let from = watching.told_since(0, 2).len();
        let (_, calls) = watching.place();
        let stop = watching.press("next");
        assert_eq!(watching.line(), i64::from(line_in(SLOW, "ROUNDS")));
        assert_eq!(watching.place().1, calls, "not the call where it began");
        watching.next_values(&values);
        // Nothing comes behind it.
        std::thread::sleep(Duration::from_millis(300));
        let events = watching.stopped.dap.request("threads", json!({}));
        assert_eq!(events["success"], true, "{events}");
        let events = watching.stopped.dap.events.iter();
        let events: Vec<_> = events
            .filter_map(|event| event["event"].as_str())
            .filter(|event| *event != "output")
            .map(str::to_owned)
            .collect();
        told.push((stop, events, watching.told_since(from, 3)));
        let state = watching.state();
        assert_eq!(state["internal"], json!([]), "{state}");
        if told.len() == 2 {
            assert_eq!(state["chosen"], json!([MARKS]), "{state}");
            let passed = state["passed"].as_u64().unwrap();
            assert!(passed >= 1000, "{passed}");
            eprintln!("marks that the program came by: {passed}");
        }
    }
    assert_eq!(told[0].2, ["running", "stopped", "values"]);
    assert_eq!(told[0], told[1]);
}

/// Lines for F10 in every way that it can end, and a loop that does not end.
const ENDS: &str = r#"#include <bits/stdc++.h>
using namespace std;
int twice(int v) {
    int r = 2 * v; // INNER
    return r;
}
int main() {
    long long sum = 0, turn = 0, rounds = 0;
    cin >> rounds;
    for (int k = 0; k < 400; ++k) {
        turn += 1; // HEAD
        for (int i = 0; i < 50; ++i) sum += twice(i); // LOOP
        sum += turn; // NEXT
    }
    for (long long i = 0; i < rounds; ++i) sum += i; // LONG
    cout << sum << endl; // END
    return 0;
}
"#;

/// However an F10 ends, its stop counts once for atc, which then has the values of that stop, and
/// the program runs for atc as soon as it goes on.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_every_stop_of_f10_counts_once_for_atc() {
    let _quiet = quiet();
    let bare = Bare::of(ENDS);
    let at = |mark: &str| line_in(ENDS, mark);
    let itself = gdb_itself();
    let fails_before = product(&failing(false));
    let fails_after = product(&failing(true));
    // The hook, where the user has breakpoints, where F10 begins and ends, and the reason that the
    // editor is told.
    type Way<'a> = (&'a str, &'a str, &'a [&'a str], &'a str, &'a str, &'a str);
    let ways: [Way; 8] = [
        ("GDB itself", &itself, &["LOOP"], "LOOP", "NEXT", "step"),
        ("way out", &product(""), &["LOOP"], "LOOP", "NEXT", "step"),
        (
            "GDB itself, breakpoint",
            &itself,
            &["LOOP", "INNER"],
            "LOOP",
            "INNER",
            "breakpoint",
        ),
        (
            "breakpoint",
            &product(""),
            &["LOOP", "INNER"],
            "LOOP",
            "INNER",
            "breakpoint",
        ),
        ("GDB itself, pause", &itself, &["LONG"], "LONG", "", ""),
        ("pause", &product(""), &["LONG"], "LONG", "", ""),
        (
            "fails before it runs",
            &fails_before,
            &["LOOP"],
            "LOOP",
            "NEXT",
            "step",
        ),
        (
            "fails after it runs",
            &fails_after,
            &["LOOP"],
            "LOOP",
            "LOOP",
            "step",
        ),
    ];
    let mut empty = Vec::new();
    for (name, hook, lines, begin, end, reason) in ways {
        let mut watching = Watching::with(&bare, hook, "20000000000\n", at(begin));
        let lines: Vec<_> = lines.iter().map(|mark| at(mark)).collect();
        watching.set_lines(&bare, &lines);
        let values = watching.values();
        let from = watching.told_since(0, 2).len();
        assert_eq!(watching.store.stop(), 1, "{name}");
        let place = watching.place();

        let stop = if end.is_empty() {
            watching.send("next");
            watching.wait_for_status("the start of the long loop", |status| {
                status == ValuesStatus::Running
            });
            watching.press("pause")
        } else {
            watching.press("next")
        };
        if !end.is_empty() {
            assert_eq!(stop.reason, reason, "{name}");
            assert_eq!(watching.line(), i64::from(at(end)), "{name}");
        }
        assert_eq!(watching.place() == place, begin == end, "{name}");
        let next = watching.next_values(&values);
        assert_eq!(watching.store.stop(), 2, "{name}");
        // To pause a program, GDB 17.2 stops in a thread that Windows makes for it, in no function of
        // the solution.
        if end.is_empty() {
            empty.push(next.functions.is_empty());
        } else {
            assert!(!next.functions.is_empty(), "{name}");
        }
        let told = watching.told_since(from, 3);
        assert_eq!(told, ["running", "stopped", "values"], "{name}");
        // No other stop comes behind it, and none of the marks is left.
        let more = watching.stop_within(Duration::from_millis(300));
        assert_eq!(more, None, "{name}");
        let state = watching.state();
        assert_eq!(state["internal"], json!([]), "{name}");
        if !name.starts_with("GDB") {
            assert_eq!(state["chosen"], json!([MARKS]), "{name}");
        }

        // The next key works, counts, and shows what is there then.
        let from = watching.told();
        let values = watching.values();
        if end.is_empty() {
            watching.set_lines(&bare, &[]);
        } else {
            watching.press("next");
            watching.next_values(&values);
            assert_eq!(watching.store.stop(), 3, "{name}");
            let told = watching.told_since(from, 3);
            assert_eq!(told, ["running", "stopped", "values"], "{name}");
            watching.set_lines(&bare, &[]);
        }
        let has_stopped_again = watching.run_on(end.is_empty());
        watching.wait_for_status("the start after the stop", |status| {
            status == ValuesStatus::Running
        });
        assert!(!matches!(watching.snapshot().reading, Reading::Current(_)));
        eprintln!("{name}: {stop:?}, stopped again by itself: {has_stopped_again}");
    }
    assert_eq!(empty[0], empty[1]);
}

/// Keeps what `turn` and `sum` of `ENDS` really were at each stop, by its number.
const TRUTH: &str = r#"
gdb.atc_truth = truth = {}
ON_STOP = Channel.on_stop


def true_stop(self, event):
    ON_STOP(self, event)
    frame = gdb.newest_frame()
    truth[self.stop] = [str(frame.read_var(name)) for name in ("turn", "sum")]


Channel.on_stop = true_stop
"#;

/// While F10 is held down, more of them come than the program stops for. What atc shows as the values
/// of now are always those of the stop that they are said to be of, and in the end those of the last
/// one.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_values_of_an_f10_that_is_held_down_are_those_of_now() {
    let _quiet = quiet();
    let bare = Bare::of(ENDS);
    let hook = adapter::gdb_launch_hook_with_steps(
        &format!("{VALUES}\n{COUNTED_VALUES}\n{TRUTH}"),
        &format!("{STEPS}\n{COUNTED_STEPS}"),
    );
    // The breakpoint at `main` of the hook is behind it already.
    let mut watching = Watching::with(&bare, &hook, "3\n", line_in(ENDS, "HEAD"));
    watching.set_lines(&bare, &[]);
    watching.values();

    let mut seen = BTreeMap::new();
    let mut requests = Vec::new();
    let mut look = |watching: &Watching| {
        let snapshot = watching.snapshot();
        if let Reading::Current(values) = &snapshot.reading {
            assert!(
                matches!(snapshot.status, ValuesStatus::Stopped(_)),
                "{snapshot:?}"
            );
            let of = snapshot.answer_to.unwrap().stop;
            let now = ["turn", "sum"].map(|name| shown(values, 0, name));
            let before = seen.insert(of, now.clone());
            assert!(before.is_none_or(|before| before == now), "stop {of}");
        }
    };
    for _ in 0..400 {
        requests.push(watching.send("next"));
        let pressed = Instant::now();
        while pressed.elapsed() < Duration::from_micros(700) {
            look(&watching);
        }
    }
    let mut done = 0;
    for request in requests {
        let answer = watching.stopped.dap.response(request);
        look(&watching);
        done += usize::from(answer["success"] == true);
    }
    // GDB works on them one after the other, and tells of each stop.
    let stops = until("the last stop", WAIT, || {
        let before = watching.store.stop();
        look(&watching);
        std::thread::sleep(Duration::from_millis(500));
        (watching.store.stop() == before).then_some(before)
    });
    let last = watching.values();
    look(&watching);
    let told = watching
        .stopped
        .run("python import gdb, json; print(json.dumps(gdb.atc_truth))");
    let truth: BTreeMap<String, [String; 2]> =
        serde_json::from_str(&told.unwrap().replace(['\r', '\n'], "")).unwrap();
    assert_eq!(truth.len() as u64, stops);
    let events = &watching.stopped.dap.events;
    let events = events.iter().filter(|event| event["event"] == "stopped");
    assert_eq!(events.count() as u64 + 1, stops);
    for (stop, values) in &seen {
        assert_eq!(values, &truth[&stop.to_string()], "stop {stop}");
    }
    let shown_last = ["turn", "sum"].map(|name| shown(&last, 0, name));
    assert_eq!(shown_last, truth[&stops.to_string()]);
    assert!(seen.contains_key(&stops));
    let chosen = watching.state()["chosen"].clone();
    let chosen = chosen.as_array().unwrap();
    let marked = chosen.iter().filter(|one| *one == MARKS).count();
    eprintln!(
        "{done} of 400 F10 were taken, {stops} stops, {marked} with marks, values of {} of them seen",
        seen.len()
    );
    assert!(marked >= 5 && seen.len() >= 5, "{chosen:?}");
}

// ---------------------------------------------------------------------------------------------
// The first F10 on a line that other calls of its function leave as well. It can take longer than
// GDB's own (DBG1_WINDOWS_SPEC.md 22.4), so nobody has to wait for it.

/// The input for `SLOW`, the line, and what the program has counted at its end. GDB's own first F10
/// takes 1 s there, and this one 27 s, and 5 ms and 5 s (GDB 18.1).
const SLOW_FIRSTS: [(&str, &str, &str); 2] = [
    ("search 2000 30\n", "SEARCH", "2003000"),
    ("calls 4000 1\n", "CALLS", "12003"),
];

/// How often each way is tried: `ATC_TEST_GDB_ROUNDS`, or 2.
fn rounds() -> u32 {
    let given = std::env::var("ATC_TEST_GDB_ROUNDS").ok();
    given.and_then(|given| given.parse().ok()).unwrap_or(2)
}

fn milliseconds(took: &[Duration]) -> String {
    let took = took
        .iter()
        .map(|one| format!("{:.1}", one.as_secs_f64() * 1e3));
    took.collect::<Vec<_>>().join(" ")
}

impl Watching {
    /// At the line `mark` of `SLOW`, with the first F10 there on its way for some time.
    fn in_a_slow_f10(bare: &Bare, hook: &str, (input, mark): (&str, &str), round: u32) -> Self {
        let mut watching = Self::with(bare, hook, input, line_in(SLOW, mark));
        watching.set_lines(bare, &[line_in(SLOW, "END")]);
        watching.values();
        watching.send("next");
        let some_time = Duration::from_millis(300 + 130 * u64::from(round % 4));
        assert_eq!(watching.stop_within(some_time), None, "it was not slow");
        watching
    }

    /// GDB has told atc the values of the stop that it told of last.
    fn values_of_stop(&mut self) {
        until("the values of the stop", SOON, || {
            let state = self.state();
            let told = state["told"].as_array().unwrap();
            (told.last().unwrap() == "values").then_some(())
        });
    }

    /// The calls from the innermost one on: the function, and where the program is in it. A function
    /// that is part of the code of another one is no call.
    fn calls(&mut self) -> Vec<(String, String)> {
        let text = |frame: &Value, name: &str| frame[name].as_str().unwrap_or("?").to_owned();
        let mut calls: Vec<_> = self
            .stopped
            .frames()
            .iter()
            .map(|frame| {
                (
                    text(frame, "name"),
                    text(frame, "instructionPointerReference"),
                )
            })
            .collect();
        while calls.len() > 1 && calls[0].1 == calls[1].1 {
            calls.remove(0);
        }
        calls
    }
}

/// The same lines with more to do, for a pause in GDB's own F10, which is faster there.
const LONGER_FIRSTS: [(&str, &str, &str); 2] = [
    ("search 8000 30\n", "SEARCH", "32012000"),
    ("calls 800000000 1\n", "CALLS", "2400000003"),
];

/// A pause in the middle of a slow first F10 comes at once and leaves no mark. What the user does
/// then starts from there: F5 runs to the end, F10 makes one step, and nothing of the program runs
/// twice or is left out. After F5, the program may stop once more (`assert_is_late_notice`), as with
/// GDB's own F10; it is then where it was or behind it.
fn a_slow_first_f10_is_paused(slow: (&str, &str, &str), of_gdb: (&str, &str, &str)) {
    let bare = Bare::of(SLOW);
    let hooks = [
        ("GDB itself", gdb_itself(), of_gdb),
        ("marks", product(""), slow),
    ];
    for (name, hook, (input, mark, total)) in hooks {
        let has_marks = name == MARKS;
        for key in ["continue", "next"] {
            let (mut took, mut again, mut places) = (Vec::new(), Vec::new(), Vec::new());
            for round in 0..rounds() {
                let mut watching = Watching::in_a_slow_f10(&bare, &hook, (input, mark), round);
                let asked = Instant::now();
                watching.press("pause");
                took.push(asked.elapsed());
                watching.values_of_stop();
                let state = watching.state();
                assert_eq!(state["internal"], json!([]), "{state}");
                let passed = state["passed"].clone();
                if has_marks {
                    assert_eq!(state["chosen"], json!([MARKS]), "{state}");
                    assert_eq!(state["recursive"], 1, "{state}");
                    assert!(passed.as_u64().unwrap() > 50, "{state}");
                }
                let told = state["told"].as_array().unwrap().len();

                if key == "next" {
                    let before = watching.calls();
                    let stop = watching.press("next");
                    assert_eq!(
                        watching.told_since(told, 3),
                        ["running", "stopped", "values"]
                    );
                    let after = watching.calls();
                    // One step from where it was: in that call or in one of those around it.
                    assert!(after.len() <= before.len(), "{before:?} {after:?}");
                    assert_eq!(
                        after[1..],
                        before[before.len() - after.len() + 1..],
                        "{before:?}"
                    );
                    places.push(format!("{} {:?}", after[0].0, stop.reason));
                }
                watching.send("continue");
                let mut stop = watching.stop_within(WAIT).expect("a stop");
                if stop.breakpoints.is_null() {
                    watching.assert_is_late_notice();
                    again.push(format!("{} in {}", stop.reason, watching.calls()[0].0));
                    watching.send("continue");
                    stop = watching.stop_within(WAIT).expect("a stop");
                }
                assert_eq!(stop.reason, "breakpoint");
                assert_eq!(watching.line(), i64::from(line_in(SLOW, "END")));
                assert_eq!(watching.evaluate("total"), total, "{input}: {key}");
                // The program came by no mark since the pause.
                let state = watching.state();
                assert_eq!(state["passed"], passed, "{state}");
                assert_eq!(state["internal"], json!([]), "{state}");
            }
            eprintln!(
                "{mark}, {name}, pause, {key}: pause after {} ms, {} of {} stopped once more {again:?} {places:?}",
                milliseconds(&took),
                again.len(),
                rounds(),
            );
            assert!(took.iter().all(|one| *one < Duration::from_secs(1)));
        }
    }
}

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_slow_first_f10_in_a_search_can_be_paused() {
    let _quiet = quiet();
    a_slow_first_f10_is_paused(SLOW_FIRSTS[0], LONGER_FIRSTS[0]);
}

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_slow_first_f10_over_many_calls_can_be_paused() {
    let _quiet = quiet();
    a_slow_first_f10_is_paused(SLOW_FIRSTS[1], LONGER_FIRSTS[1]);
}

/// Stop in the middle of a slow first F10 ends the program at once, in both ways in which an editor
/// asks for it.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_slow_first_f10_can_be_stopped() {
    let _quiet = quiet();
    let bare = Bare::of(SLOW);
    let own = LONGER_FIRSTS.map(|slow| ("GDB itself", gdb_itself(), slow));
    let new = SLOW_FIRSTS.map(|slow| (MARKS, product(""), slow));
    for (name, hook, (input, mark, _)) in own.into_iter().chain(new) {
        for way in ["terminate", "disconnect"] {
            let mut took = Vec::new();
            for round in 0..rounds() {
                let mut watching = Watching::in_a_slow_f10(&bare, &hook, (input, mark), round);
                let asked = Instant::now();
                let dap = &mut watching.stopped.dap;
                if way == "terminate" {
                    dap.send(way, json!({}));
                    dap.event("exited");
                    took.push(asked.elapsed());
                } else {
                    dap.send(way, json!({"terminateDebuggee": true}));
                    until("the end of GDB", SOON, || {
                        watching.stopped.gdb.try_wait().unwrap()
                    });
                    took.push(asked.elapsed());
                }
                assert!(watching.stopped.program.wait(WAIT).unwrap());
            }
            eprintln!(
                "{mark}, {name}, {way}: over after {} ms",
                milliseconds(&took)
            );
            assert!(took.iter().all(|one| *one < Duration::from_secs(1)));
        }
    }
}

/// What `gdb_step.py` of the product remembers in the GDB of a session: whether it is on, the marks
/// that are there, and the lines that it leaves to GDB.
const REMEMBERED: &str = "python import gdb, json, os, sys; \
    s = sys.modules['gdb.dap.next'].exec_and_expect_stop.__globals__; \
    print(json.dumps([os.getpid(), gdb.VERSION, s['is_on'], \
    len([b for b in gdb.breakpoints() if isinstance(b, s['Mark'])]), len(s['recursive'])]))";

/// In a session of the product, a Restart in the middle of a slow first F10, paused or not, starts a
/// run that knows nothing of the one before: its F10 is a first one again, and the program runs from
/// its beginning to its end.
fn a_slow_first_f10_is_restarted((input, mark, total): (&str, &str, &str)) {
    let machine = Machine::new();
    let run = |adapter: &mut Adapter, command: &str| {
        let asked = json!({"expression": command, "context": "repl"});
        let answer = adapter.dap.request("evaluate", asked);
        let told = answer["body"]["result"].as_str();
        told.unwrap_or_else(|| panic!("{answer}")).to_owned()
    };
    let remembered = |adapter: &mut Adapter| -> Value {
        let told: Vec<Value> = serde_json::from_str(&run(adapter, REMEMBERED)).unwrap();
        tell_gdb_of_session(&told[0], &told[1]);
        told[2..].iter().cloned().collect()
    };
    let some_time = Duration::from_millis(500);
    let words: Vec<_> = input.split_whitespace().collect();
    let given = format!(
        "command = \"{}\"; n = {}; k = {};",
        words[0], words[1], words[2]
    );
    let source = SLOW.replace("cin >> command >> n >> k;", &given);
    std::fs::write(machine.contest.join("A.cpp"), &source).unwrap();
    let line = line_in(SLOW, mark);
    for is_paused in [true, false] {
        let mut session = machine.start("plain");
        session.claim();
        // At the line, with the first F10 on its way.
        let begin = |session: &mut Session<'_>| {
            let mut adapter = session.adapter();
            session.launch(&mut adapter, &[line]);
            let stopped = adapter.stopped_at(line);
            let thread = stopped["body"]["threadId"].as_i64().unwrap();
            assert_eq!(remembered(&mut adapter), json!([true, 0, 0]));
            adapter.set_breakpoints(&machine.tool_contest(), &[]);
            adapter.dap.send("next", json!({"threadId": thread}));
            let early = adapter.dap.event_within("stopped", some_time);
            assert_eq!(early, None, "it was not slow");
            (adapter, thread)
        };
        let pause = |adapter: &mut Adapter, thread: i64| {
            adapter.dap.send("pause", json!({"threadId": thread}));
            let stopped = adapter.dap.event("stopped");
            assert_eq!(remembered(adapter), json!([true, 0, 1]));
            stopped["body"]["threadId"].as_i64().unwrap()
        };

        let (mut first, thread) = begin(&mut session);
        if is_paused {
            pause(&mut first, thread);
        }
        let asked = Instant::now();
        session.restart(&mut first);
        let restarted = asked.elapsed();
        assert_eq!(session.output(1, Stream::Stdout), "");

        let (mut second, thread) = begin(&mut session);
        let asked = Instant::now();
        let ended = if is_paused {
            let thread = pause(&mut second, thread);
            second.proceed(thread);
            // It may stop once more, as in `assert_is_late_notice`.
            if let Some(again) = second.dap.event_within("stopped", some_time) {
                assert_eq!(run(&mut second, NOTICE).trim(), ONE_INSTRUCTION);
                assert_eq!(remembered(&mut second), json!([true, 0, 1]));
                second.proceed(again["body"]["threadId"].as_i64().unwrap());
            }
            assert_eq!(session.run_to_end(&mut second), 0);
            None
        } else {
            session.stop(&mut second);
            Some(asked.elapsed())
        };
        let completion = session.completion();
        assert_eq!(completion.reclaim, Reclaim::Reclaimed, "{completion:?}");
        let output = session.output(2, Stream::Stdout);
        let expected = if is_paused {
            format!("{total}\n")
        } else {
            String::new()
        };
        assert_eq!(output, expected, "{mark}");
        session.assert_removed();
        eprintln!(
            "{mark}, paused: {is_paused}: the adapter was over {} ms after Restart, {} ms after Stop",
            milliseconds(&[restarted]),
            ended.map_or("-".into(), |ended| milliseconds(&[ended])),
        );
    }
}

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_slow_first_f10_in_a_search_can_be_restarted() {
    let _quiet = quiet();
    a_slow_first_f10_is_restarted(SLOW_FIRSTS[0]);
}

#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_slow_first_f10_over_many_calls_can_be_restarted() {
    let _quiet = quiet();
    a_slow_first_f10_is_restarted(SLOW_FIRSTS[1]);
}

// ---------------------------------------------------------------------------------------------
// Where the program stops, compared with GDB's own steps.

/// How many GDBs run at the same time.
const AT_ONCE: usize = 6;

/// Does `work` for all of `items`, some of them at the same time. Each of the threads that do it
/// begins with what `begin` makes.
fn side_by_side<T: Sync, W, R: Send>(
    items: &[T],
    begin: impl Fn() -> W + Sync,
    work: impl Fn(&W, &T) -> R + Sync,
) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work_on = || {
        let own = begin();
        let mut done = Vec::new();
        while let Some((at, item)) = {
            let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            items.get(at).map(|item| (at, item))
        } {
            done.push((at, work(&own, item)));
        }
        done
    };
    let mut done = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..AT_ONCE.min(items.len()))
            .map(|_| scope.spawn(work_on))
            .collect();
        let done = threads.into_iter().flat_map(|thread| {
            thread
                .join()
                .unwrap_or_else(|error| std::panic::resume_unwind(error))
        });
        done.collect::<Vec<_>>()
    });
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

/// The breakpoints that a program of `programs` asks for, as the editor sends them.
fn breakpoints_in(source: &str) -> Vec<Value> {
    let lines = source.lines().zip(1..);
    let marked = lines.filter_map(|(text, line)| {
        if text.ends_with("// BP") {
            Some(json!({"line": line}))
        } else {
            let (_, condition) = text.split_once("// COND ")?;
            Some(json!({"line": line, "condition": condition}))
        }
    });
    marked.collect()
}

/// Where a program stopped, as the editor and the user see it.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    key: &'static str,
    /// Why, the function, the line, the address, and the number of calls; or the end of the program.
    stop: String,
    /// The breakpoints of the user with what belongs to them, and where the internal ones are.
    user: Value,
    internal: Value,
    variables: Vec<Local>,
}

/// A variable of the function that stopped.
#[derive(Debug, Clone, PartialEq)]
struct Local {
    name: String,
    value: String,
    /// It is declared on the line of the stop or behind it. It may have no value yet, and then this is
    /// whatever its memory held, so `difference` does not look at it.
    may_be_unset: bool,
}

/// The variables of the newest function by the scopes in which GDB's debug adapter tells them, in its
/// order: the name, and `may_be_unset` of [`Local`]. An argument has its value from the call on.
const DECLARED: &str = "python import gdb, json; from gdb.FrameDecorator import FrameVars; \
    here = gdb.newest_frame().find_sal().line; found = FrameVars(gdb.newest_frame()); \
    print(json.dumps({ \
    'Arguments': [[one.symbol().name, False] for one in found.fetch_frame_args()], \
    'Locals': [[one.symbol().name, one.symbol().line >= here] for one in found.fetch_frame_locals()]}))";

/// All stops of a program, and what F10 did.
struct Walked {
    seen: Vec<Seen>,
    told_breakpoints: Vec<(String, i64)>,
    /// Why GDB stepped itself, or that there were marks, for each F10.
    chosen: Vec<String>,
    output: String,
}

impl Walked {
    fn marks(&self) -> usize {
        self.chosen.iter().filter(|one| *one == MARKS).count()
    }
}

/// The keys that are pressed one after the other.
#[derive(Debug, Clone, Copy)]
enum Keys {
    OnlyF10,
    /// F10, F11, Shift+F11, and F5, in an order that this number makes.
    Mixed(u64),
}

impl Stopped {
    /// `bare` with the breakpoints of its source, at the first one of them.
    fn at_the_first_mark(bare: &Bare, source: &str, hook: &str, input: &str) -> Self {
        let all = breakpoints_in(source);
        let without_condition = all.iter().filter(|one| one["condition"].is_null());
        let mut lines: Vec<_> = without_condition.map(line_of_breakpoint).collect();
        if lines.is_empty() {
            lines = all.iter().map(line_of_breakpoint).collect();
        }
        let files = [(bare.root.join("A.cpp"), lines)];
        let mut stopped = Self::at_first(bare, hook, input, &files, |_| {});
        stopped.set_all(bare, &all);
        stopped
    }

    fn set_all(&mut self, bare: &Bare, breakpoints: &[Value]) -> Value {
        let file = json!({"path": bare.root.join("A.cpp")});
        let asked = json!({"source": file, "breakpoints": breakpoints});
        let answer = self.dap.request("setBreakpoints", asked);
        assert_eq!(answer["success"], true, "{answer}");
        answer
    }

    /// The variables of the newest function, which is that of `frame`.
    fn locals(&mut self, frame: &Value) -> Vec<Local> {
        let declared = self.run(DECLARED).unwrap().replace(['\r', '\n'], "");
        let declared: BTreeMap<String, Vec<(String, bool)>> =
            serde_json::from_str(&declared).unwrap();
        let scopes = self.dap.request("scopes", json!({"frameId": frame}));
        let mut variables = Vec::new();
        for scope in scopes["body"]["scopes"].as_array().into_iter().flatten() {
            let Some(declared) = declared.get(scope["name"].as_str().unwrap()) else {
                continue;
            };
            let mut ask = |start: i64, count: i64| {
                let (mut answer, _) = self.ask(&scope["variablesReference"], (start, count), WAIT);
                answer["body"]["variables"].take()
            };
            // GDB tells none of them if it cannot read one, as a text without a place yet.
            let found = match ask(0, 0) {
                Value::Array(found) => found,
                _ => (0..)
                    .map(|at| ask(at, 1)[0].clone())
                    .take(declared.len())
                    .collect(),
            };
            assert_eq!(found.len(), declared.len(), "{declared:?} {found:?}");
            for (found, (name, may_be_unset)) in found.iter().zip(declared) {
                // One that hides another one of the same name has a number behind its name.
                let told = found["name"].as_str().unwrap_or(name);
                assert_eq!(told.split(" #").next(), Some(name.as_str()));
                variables.push(Local {
                    name: told.to_owned(),
                    value: without_addresses(found["value"].as_str().unwrap_or("unreadable")),
                    may_be_unset: *may_be_unset,
                });
            }
        }
        variables
    }

    /// The program as it stands after `key`, or its end.
    fn seen(&mut self, key: &'static str, stop: Option<Stop>) -> Seen {
        let Some(stop) = stop else {
            let mut events = self.dap.events.iter();
            let end = events.rfind(|event| event["event"] == "exited");
            let end = end.unwrap_or_else(|| panic!("neither a stop nor an end after {key}"));
            let code = end["body"]["exitCode"].clone();
            let state = self.state();
            return Seen {
                key,
                stop: format!("the end: {code}"),
                user: state["user"].clone(),
                internal: state["internal"].clone(),
                variables: Vec::new(),
            };
        };
        let frames = self.frames();
        let state = self.state();
        let variables = self.locals(&frames[0]["id"]);
        let name = frames[0]["name"].as_str().unwrap_or("?");
        Seen {
            key,
            stop: format!(
                "{} {} in {} line {} at {}, {} calls",
                stop.reason,
                stop.breakpoints,
                name.split('(').next().unwrap(),
                frames[0]["line"],
                frames[0]["instructionPointerReference"],
                frames.len()
            ),
            user: state["user"].clone(),
            internal: state["internal"].clone(),
            variables,
        }
    }

    fn walked(mut self, seen: Vec<Seen>) -> Walked {
        let state = self.state();
        let chosen = state["chosen"].as_array().unwrap().iter();
        Walked {
            seen,
            told_breakpoints: self.told_breakpoints(),
            chosen: chosen.map(|one| one.as_str().unwrap().to_owned()).collect(),
            output: self.output(),
        }
    }

    /// Presses `key` and looks at what comes of it. Nothing else may have come before.
    fn look_after(&mut self, key: &'static str) -> Seen {
        let more = self.dap.events.iter();
        let more: Vec<_> = more.filter(|event| event["event"] == "stopped").collect();
        assert!(more.is_empty(), "one key, and more stops: {more:?}");
        self.send(key);
        let stop = self.stop_within(WAIT);
        self.seen(key, stop)
    }
}

/// Two runs of a program do not have the same memory.
fn without_addresses(value: &str) -> String {
    let mut parts = value.split("0x");
    let mut text = parts.next().unwrap().to_owned();
    for part in parts {
        text += "0x";
        text += part.trim_start_matches(|one: char| one.is_ascii_hexdigit());
    }
    text
}

fn line_of_breakpoint(breakpoint: &Value) -> u32 {
    u32::try_from(breakpoint["line"].as_u64().unwrap()).unwrap()
}

/// Presses keys in a program until it ends, at most `most` times.
fn walk(bare: &Bare, source: &str, hook: &str, keys: Keys, most: usize) -> Walked {
    let mut stopped = Stopped::at_the_first_mark(bare, source, hook, "");
    let mut seen = vec![stopped.seen("", Some(Stop::first()))];
    let mut random = match keys {
        Keys::OnlyF10 => 0,
        Keys::Mixed(seed) => seed * 2 + 1,
    };
    while seen.len() <= most && !stopped.has_exited() {
        let key = match keys {
            Keys::OnlyF10 => "next",
            Keys::Mixed(_) => {
                random = random
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                // GDB does not step out of `main`.
                let is_main = stopped.frames().len() == 1;
                match random >> 60 {
                    0..=6 => "next",
                    7..=10 => "stepIn",
                    11..=13 if !is_main => "stepOut",
                    14..=15 if !is_main => "continue",
                    _ => "next",
                }
            }
        };
        seen.push(stopped.look_after(key));
    }
    stopped.walked(seen)
}

impl Stop {
    fn first() -> Self {
        Self {
            reason: "first".into(),
            breakpoints: Value::Null,
        }
    }
}

/// Walks through each program with GDB's own F10, and with that of the product. Every stop is
/// the same: why, where, in which call, with which variables, and with what the breakpoints of the
/// user have. Says how many of the F10 there had marks.
fn assert_same_stops(programs: &[(String, String)], keys: &[Keys], most: usize) -> usize {
    let hooks = [gdb_itself(), product("")];
    let done = side_by_side(
        programs,
        || (),
        |(), (name, source)| {
            let bare = Bare::of(source);
            let mut marks = 0;
            let (mut stops, mut differences) = (0, Vec::new());
            for keys in keys {
                let run = |hook: &str| walk(&bare, source, hook, *keys, most);
                let (own, new) = (run(&hooks[0]), run(&hooks[1]));
                marks += new.marks();
                stops += own.seen.len();
                assert!(new.seen.iter().all(|seen| seen.internal == json!([])));
                let found = difference(&own, &new);
                differences.extend(found.map(|what| format!("{name}, {keys:?}, {what}")));
            }
            (name.clone(), stops, marks, differences)
        },
    );
    let stops: usize = done.iter().map(|(_, stops, _, _)| stops).sum();
    let marks = done.iter().map(|(_, _, marks, _)| marks).sum();
    for (name, stops, marks, _) in &done {
        eprintln!("{name}: {stops} stops, {marks} F10 with marks");
    }
    let differences: Vec<_> = done.iter().flat_map(|done| &done.3).collect();
    eprintln!(
        "{} programs, {stops} stops, {marks} F10 with marks, {} differences",
        done.len(),
        differences.len()
    );
    assert!(
        differences.is_empty(),
        "{}",
        differences
            .into_iter()
            .map(|difference| format!("{difference}\n"))
            .collect::<String>()
    );
    marks
}

impl Seen {
    /// Without the values that nobody can expect (`Local::may_be_unset`). Their names stay.
    fn expected(&self) -> Self {
        let mut expected = self.clone();
        for variable in &mut expected.variables {
            if variable.may_be_unset {
                variable.value.clear();
            }
        }
        expected
    }
}

/// What is different between a run with GDB's own steps and one with those of the product, if anything
/// is. Each of the two runs once: a value that is wrong only now and then would be right in another
/// run. A program with a variable that has no value behind its declaration has to give it one.
fn difference(own: &Walked, new: &Walked) -> Option<String> {
    let expected = |run: &Walked, at: usize| run.seen.get(at).map(Seen::expected);
    let stops = 0..own.seen.len().max(new.seen.len());
    let mut different = stops.filter(|at| expected(own, *at) != expected(new, *at));
    if let Some(at) = different.next() {
        return Some(format!(
            "stop {at}\n  before {:?}\n  GDB    {:?}\n  atc    {:?}",
            own.seen.get(at.wrapping_sub(1)).map(|seen| &seen.stop),
            own.seen.get(at),
            new.seen.get(at)
        ));
    }
    (own.told_breakpoints != new.told_breakpoints).then(|| {
        format!(
            "the editor heard of the breakpoints {:?}, not {:?}",
            new.told_breakpoints, own.told_breakpoints
        )
    })
}

/// Those of `programs`, and with `ATC_TEST_GDB_PROGRAMS` all sources in that directory.
fn programs_of(programs: &[(&str, &str)]) -> Vec<(String, String)> {
    let programs = programs.iter();
    let mut programs: Vec<_> = programs
        .map(|(name, body)| ((*name).to_owned(), format!("{}{body}", programs::HEAD)))
        .collect();
    if let Some(directory) = std::env::var_os("ATC_TEST_GDB_PROGRAMS") {
        let files = std::fs::read_dir(directory).unwrap();
        let mut files: Vec<_> = files.map(|file| file.unwrap().path()).collect();
        files.sort();
        programs = files
            .iter()
            .map(|file| {
                let source = std::fs::read_to_string(file).unwrap();
                (
                    file.file_name().unwrap().to_string_lossy().into_owned(),
                    source,
                )
            })
            .collect();
    }
    programs
}

/// F10 from the first breakpoint to the end of each program stops where GDB's own does.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_f10_stops_where_gdb_itself_does() {
    let _quiet = quiet();
    let marks = assert_same_stops(&programs_of(programs::PROGRAMS), &[Keys::OnlyF10], 150);
    assert!(marks >= 100, "{marks}");
}

/// The same with F10, F11, Shift+F11, and F5 mixed.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_mixed_keys_stop_where_they_do_with_gdb_itself() {
    let _quiet = quiet();
    let keys = [Keys::Mixed(1), Keys::Mixed(2)];
    let marks = assert_same_stops(&programs_of(programs::PROGRAMS), &keys, 45);
    assert!(marks >= 40, "{marks}");
}

/// Both in programs that were made at random. Their last one also runs with the checks of the
/// standard library (`_GLIBCXX_DEBUG`), which make the code of a line much longer.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_generated_programs_stop_where_they_do_with_gdb_itself() {
    let _quiet = quiet();
    let mut programs = programs_of(programs::GENERATED);
    let (name, source) = programs.last().unwrap().clone();
    programs.push((
        format!("{name}, checked"),
        format!("#define _GLIBCXX_DEBUG\n{source}"),
    ));
    let marks = assert_same_stops(&programs, &[Keys::OnlyF10, Keys::Mixed(4)], 60);
    assert!(marks >= 100, "{marks}");
}

/// The same for recursions whose calls all leave the line, with a breakpoint in every call, and only
/// in the first one, where F10 goes over the whole search.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_f10_in_a_recursion_stops_in_the_same_call() {
    let _quiet = quiet();
    let mut programs = programs_of(programs::RECURSIONS);
    for (name, source) in programs.clone() {
        let first = source.replace("// BP", "// COND v == 1");
        programs.push((format!("{name}, first call"), first));
    }
    let marks = assert_same_stops(&programs, &[Keys::OnlyF10, Keys::Mixed(3)], 60);
    assert!(marks >= 6, "{marks}");
}

/// A source with functions for the tests below. The input names the one to run.
const SCENES: &str = r##"#include <windows.h>
#include <bits/stdc++.h>
using namespace std;
int calls = 0;
jmp_buf back;
int slow(int i) {
    Sleep(1); // SLOW
    return i;
}
int twice(int i) {
    int r = 2 * i; // TWICE
    return r;
}
void waits() {
    int s = 0;
    for (int i = 0; i < 300; ++i) s += slow(i); // WAITS
    s += 1; // WAITED
    s += 2;
}
void crashes() {
    int s = 0, *p[3] = {&s, &s, nullptr};
    for (int i = 0; i < 3; ++i) s += *p[i]; // CRASHES
    s += 1;
}
void two_ways() {
    int s = 0;
    for (int i = 0; i < 9; ++i) if (i == 5) goto out; else s += i; // TWO_WAYS
    s += 1;
out:
    s += 2; // OUT
}
void rounds() {
    int s = 0;
    for (int k = 0; k < 6; ++k) {
        for (int i = 0; i < 5; ++i) s += twice(i); // ROUND
        s += 1; // AFTER
        s += 2;
    }
    s += 3;
}
void range() {
    vector<int> a = {1, 2, 3};
    int s = 0;
    for (int x : a) s += x; // RANGE
    s += 1;
}
void heads() {
    vector<int> a = {3, 1, 2};
    int s = 0; // HEADS
    for (int i = 0; i < 3; ++i) {
        s += i;
    }
    while (s < 9) {
        s += 2;
    }
    for (int x : a) {
        s += x;
    }
    do {
        s -= 1;
    } while (s > 12);
    sort(a.begin(), a.end());
    s = a[0] + twice(s);
}
int throws(int i) {
    if (i == 3 && calls == 1) throw 7;
    return i;
}
int jumps(int i) {
    if (i == 3 && calls == 1) longjmp(back, 1);
    return i;
}
// The line is left by an exception or longjmp, and the same call leaves it later at its end.
void same_line() {
    int s = 0;
    calls = 1;
    for (int i = 0; i < 6; ++i) try { s += throws(i); } catch (int) { s += 100; } // SAME_LINE
    s += 1; // SAME_LINE_OUT
}
void next_line() {
    int s = 0;
    for (int k = 0; k < 2; ++k) {
        ++calls;
        try {
            for (int i = 0; i < 6; ++i) s += throws(i); // NEXT_LINE
            s += 1; // NEXT_LINE_OUT
        } catch (int) { s += 100; }
    }
}
void last_in_try() {
    int s = 0;
    for (int k = 0; k < 2; ++k) {
        ++calls;
        try {
            for (int i = 0; i < 6; ++i) s += throws(i); // LAST_IN_TRY
        } catch (int) {
            s += 100;
        }
        s += 1; // LAST_IN_TRY_OUT
    }
}
void long_jump() {
    int s = 0;
    for (volatile int k = 0; k < 2; ++k) {
        ++calls;
        if (setjmp(back) == 0) {
            for (int i = 0; i < 6; ++i) s += jumps(i); // LONG_JUMP
            s += 1; // LONG_JUMP_OUT
        }
    }
}
// The whole call is left, and the function is called again where it was.
int thrown(int n) {
    int s = 0;
    for (int i = 0; i < n; ++i) s += throws(i); // THROWN
    s += 1; // THROWN_OUT
    return s;
}
int jumped(int n) {
    int s = 0;
    for (int i = 0; i < n; ++i) s += jumps(i); // JUMPED
    s += 1; // JUMPED_OUT
    return s;
}
void calls_again(int (*f)(int), int second) {
    int s = 0;
    for (volatile int k = 0; k < 3; ++k) {
        ++calls;
        if (setjmp(back) == 0) try { s += f(k == 0 ? 6 : second); } catch (int) { s += 100; }
    }
}
int main() {
    string command;
    cin >> command;
    if (command == "waits") waits();
    if (command == "crashes") crashes();
    if (command == "two_ways") two_ways();
    if (command == "rounds") rounds();
    if (command == "range") range();
    if (command == "heads") heads();
    if (command == "same_line") same_line();
    if (command == "next_line") next_line();
    if (command == "last_in_try") last_in_try();
    if (command == "long_jump") long_jump();
    if (command == "thrown") calls_again(thrown, 6);
    if (command == "thrown_shorter") calls_again(thrown, 0);
    if (command == "jumped") calls_again(jumped, 6);
    if (command == "jumped_shorter") calls_again(jumped, 0);
    int done = 0; // END
    return done;
}
"##;

/// A program of `SCENES` at its line `mark`, with only the `breakpoints` that are given.
fn at_scene(bare: &Bare, hook: &str, command: &str, mark: &str, breakpoints: &[Value]) -> Stopped {
    let line = line_in(SCENES, mark);
    let mut stopped = Stopped::at_line(bare, hook, command, line, |_| {});
    stopped.set_all(bare, breakpoints);
    stopped
}

fn at_mark(mark: &str) -> Value {
    json!({"line": line_in(SCENES, mark)})
}

/// The line that has `mark` in `source`, for each stop.
fn mark_at(source: &str, line: &Value) -> String {
    let line = usize::try_from(line.as_u64().unwrap_or(0)).unwrap();
    let text = source.lines().nth(line.wrapping_sub(1)).unwrap_or("");
    let mark = text.split_once("// ").map(|(_, mark)| mark.to_owned());
    mark.unwrap_or_else(|| format!("line {line}"))
}

/// Where the program stops somewhere else than with GDB's own F10, and the user decided that this is
/// fine: once an exception or `longjmp` left the line in the middle of the loop. How it stops there
/// must not change without notice.
///
/// 1. The same call leaves the line again later: it stops there, where GDB's own F10 can go on.
/// 2. The function is called again where the call was that is gone: it stops in the second call.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_after_an_exception_or_longjmp_f10_stops_at_the_next_way_out() {
    let _quiet = quiet();
    let scenes = [
        // What runs, where F10 begins, where it stops, and `calls` there.
        ("same_line", "SAME_LINE", "SAME_LINE_OUT", "1"),
        ("next_line", "NEXT_LINE", "NEXT_LINE_OUT", "2"),
        ("last_in_try", "LAST_IN_TRY", "LAST_IN_TRY_OUT", "1"),
        ("long_jump", "LONG_JUMP", "LONG_JUMP_OUT", "2"),
        ("thrown", "THROWN", "THROWN_OUT", "2"),
        ("thrown_shorter", "THROWN", "THROWN_OUT", "2"),
        ("jumped", "JUMPED", "JUMPED_OUT", "2"),
        ("jumped_shorter", "JUMPED", "JUMPED_OUT", "2"),
    ];
    let hooks = [gdb_itself(), product("")];
    let ends = side_by_side(
        &scenes,
        || Bare::of(SCENES),
        |bare, (command, mark, ..)| {
            hooks.each_ref().map(|hook| {
                let mut stopped = at_scene(bare, hook, command, mark, &[at_mark("END")]);
                let stop = stopped.press_f10();
                let frames = stopped.frames();
                let state = stopped.state();
                assert_eq!(state["internal"], json!([]), "{command}");
                (
                    stop.reason,
                    mark_at(SCENES, &frames[0]["line"]),
                    stopped.value("calls"),
                    state["chosen"].clone(),
                )
            })
        },
    );
    for ((command, ..), [own, new]) in scenes.iter().zip(&ends) {
        eprintln!("{command}: GDB itself {own:?}, with marks {new:?}");
    }
    for ((command, _, out, calls), [_, new]) in scenes.iter().zip(&ends) {
        let expected = (
            "step".into(),
            (*out).into(),
            (*calls).into(),
            json!([MARKS]),
        );
        assert_eq!(new, &expected, "{command}");
    }
}

impl Stopped {
    fn press_f10(&mut self) -> Stop {
        self.send("next");
        let stop = self.stop_within(WAIT);
        stop.unwrap_or_else(|| panic!("no stop after F10: {:?}", self.dap.events))
    }

    fn value(&mut self, expression: &str) -> String {
        let command = format!("python print(gdb.parse_and_eval({expression:?}))");
        self.run(&command).unwrap().trim().to_owned()
    }
}

/// Presses `keys` in a program of `SCENES`.
fn pressed(
    bare: &Bare,
    hook: &str,
    (command, mark): (&str, &str),
    prepare: impl Fn(&mut Stopped),
    keys: &[&'static str],
) -> Walked {
    let mut stopped = at_scene(bare, hook, command, mark, &[]);
    prepare(&mut stopped);
    let mut seen = Vec::new();
    for key in keys {
        seen.push(stopped.look_after(key));
        if stopped.has_exited() {
            break;
        }
    }
    stopped.walked(seen)
}

/// F10 on the head of a loop with a body of its own, on a line without a loop, and in a function that
/// the compiler put into the line (F11 on a range-based `for` leads there) steps as GDB does.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_on_any_other_line_is_that_of_gdb() {
    let _quiet = quiet();
    let hooks = [gdb_itself(), product("")];
    let f10 = ["next"; 60];
    let mut ways: Vec<(&str, &str, Vec<&'static str>)> = vec![("heads", "HEADS", f10.to_vec())];
    // From each place inside the line.
    for before in 1..=10 {
        let mut keys = vec!["stepIn"; before];
        keys.push("next");
        ways.push(("range", "RANGE", keys));
    }
    let done = side_by_side(
        &ways,
        || Bare::of(SCENES),
        |bare, (command, mark, keys)| {
            let press = |hook: &str| pressed(bare, hook, (command, mark), |_| {}, keys);
            let (own, new) = (press(&hooks[0]), press(&hooks[1]));
            assert_eq!(
                difference(&own, &new),
                None,
                "{command}, {} keys",
                keys.len()
            );
            new.chosen
        },
    );
    let heads = &done[0];
    assert!(heads.len() >= 30, "{heads:?}");
    assert!(heads.iter().all(|one| one != MARKS), "{heads:?}");
    let inside = "the program is in a function that the compiler put into the line";
    let inside = done[1..].iter().filter(|chosen| *chosen == &[inside]);
    let inside = inside.count();
    eprintln!(
        "{} F10 on other lines, {inside} in functions inside the line",
        heads.len()
    );
    assert!(inside >= 2);
}

/// Text for `product`: the second mark of an F10 cannot be made, or the first one only by half.
const SETUP_FAILS: [&str; 2] = [
    r#"
MADE = Mark.__init__


def second_fails(mark, run, address):
    if run.marks:
        raise gdb.error("injected")
    MADE(mark, run, address)


Mark.__init__ = second_fails
"#,
    r#"
def refuse(*_):
    raise gdb.error("injected")


Mark.thread = property(refuse, refuse)
"#,
];

/// Text for `product`: marks are left where they are.
const LEAKS: &str = r#"
def is_removed(_mark):
    return True
"#;

/// Ends an F10 in every way there is but a Restart, which starts a new GDB, and returns what is left
/// of the marks then. `added` is for `product`.
fn left_after_each_end(added: &str) -> Vec<(&'static str, Value)> {
    let ends = [
        "setup",
        "setup by half",
        "breakpoint",
        "pause",
        "terminate",
        "crash",
        "way out",
    ];
    let left = side_by_side(
        &ends,
        || Bare::of(SCENES),
        |bare, end| {
            let fails = match *end {
                "setup" => SETUP_FAILS[0],
                "setup by half" => SETUP_FAILS[1],
                _ => "",
            };
            let hook = product(&format!("{added}\n{fails}"));
            let (command, mark) = match *end {
                "crash" => ("crashes", "CRASHES"),
                "setup" | "setup by half" | "way out" => ("two_ways", "TWO_WAYS"),
                _ => ("waits", "WAITS"),
            };
            let breakpoints = match *end {
                "breakpoint" => vec![json!({"line": line_in(SCENES, "SLOW"), "hitCondition": "5"})],
                _ => Vec::new(),
            };
            let mut stopped = at_scene(bare, &hook, command, mark, &breakpoints);
            let user = stopped.state()["user"].clone();
            stopped.send("next");
            if matches!(*end, "pause" | "terminate") {
                assert_eq!(stopped.stop_within(Duration::from_millis(150)), None);
                stopped.send(end);
            }
            let stop = stopped.stop_within(WAIT);
            assert_eq!(stop.is_none(), *end == "terminate", "{end}: {stop:?}");
            let line = stop.map(|_| stopped.frames()[0]["line"].clone());
            let place = line.map_or("the end".into(), |line| mark_at(SCENES, &line));
            match *end {
                "breakpoint" => assert_eq!(place, "SLOW"),
                "crash" => assert_eq!(place, "CRASHES"),
                "setup" | "setup by half" | "way out" => assert_eq!(place, "OUT"),
                _ => {}
            }
            let state = stopped.state();
            let expected = if fails.is_empty() { MARKS } else { "injected" };
            assert_eq!(state["chosen"], json!([expected]), "{end}");
            if user == json!([]) {
                assert_eq!(state["user"], user, "{end}");
            }
            state["internal"].clone()
        },
    );
    ends.into_iter().zip(left).collect()
}

/// Whatever ends an F10, no mark is left. A hook that leaves them is found out in each of the ways,
/// so this would tell.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_no_mark_is_left_however_an_f10_ends() {
    let _quiet = quiet();
    for (end, left) in left_after_each_end("") {
        assert_eq!(left, json!([]), "{end}");
    }
    for (end, left) in left_after_each_end(LEAKS) {
        eprintln!("{end}: a hook that leaves its marks has {left}");
        assert_ne!(left, json!([]), "{end}");
    }
}

/// Breakpoints of the user at the way out of a loop and in a function that it calls: with a condition,
/// a number of hits, a message, or switched off. They stop and count as with GDB itself, and stay as
/// they are.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_leaves_the_breakpoints_of_the_user_alone() {
    let _quiet = quiet();
    let hooks = [gdb_itself(), product("")];
    let with = |mark: &str, name: &str, value: &str| {
        let mut breakpoint = at_mark(mark);
        if !name.is_empty() {
            breakpoint[name] = json!(value);
        }
        breakpoint
    };
    let off = "off";
    let sets = [
        ("", vec![with("AFTER", "", "")]),
        ("", vec![with("AFTER", "condition", "s == -1")]),
        ("", vec![with("AFTER", "condition", "k == 1")]),
        ("", vec![with("AFTER", "hitCondition", "2")]),
        ("", vec![with("AFTER", "logMessage", "s is {s}")]),
        (off, vec![with("AFTER", "", "")]),
        (
            "",
            vec![with("ROUND", "", ""), with("TWICE", "condition", "i == 3")],
        ),
        (
            "",
            vec![with("TWICE", "hitCondition", "7"), with("AFTER", "", "")],
        ),
        ("", vec![with("TWICE", "logMessage", "i is {i}")]),
        (
            off,
            vec![with("TWICE", "", ""), with("AFTER", "condition", "k > 0")],
        ),
    ];
    let mut keys = vec!["next"; 9];
    keys.extend(["continue", "next", "next"]);
    let logged = |walked: &Walked| -> Vec<String> {
        let lines = walked.output.lines();
        let lines = lines.filter(|line| line.starts_with("s is ") || line.starts_with("i is "));
        // GDB may write of a thread right behind it.
        lines
            .map(|line| line.split('[').next().unwrap().to_owned())
            .collect()
    };
    side_by_side(
        &sets,
        || Bare::of(SCENES),
        |bare, (state, breakpoints)| {
            let what = format!("{state} {breakpoints:?}");
            let prepare = |stopped: &mut Stopped| {
                stopped.set_all(bare, breakpoints);
                if *state == off {
                    stopped.run("disable").unwrap();
                }
                let user = stopped.state()["user"].clone();
                assert_eq!(user.as_array().unwrap().len(), breakpoints.len());
            };
            let press = |hook: &str| pressed(bare, hook, ("rounds", "ROUND"), prepare, &keys);
            let (own, new) = (press(&hooks[0]), press(&hooks[1]));
            assert_eq!(difference(&own, &new), None, "{what}");
            let messages = logged(&new);
            assert_eq!(messages, logged(&own), "{what}");
            assert_eq!(messages.is_empty(), !what.contains("logMessage"), "{what}");
            eprintln!(
                "{what}: {} stops, {} F10 with marks, {} messages",
                new.seen.len(),
                new.marks(),
                messages.len()
            );
            assert!(new.marks() >= 1);
        },
    );
}

/// `stepi 0` fails, with which atc tells where the program is after a failure.
const NO_PLACE: &str = r#"
EXECUTE = gdb.execute


def execute(command, *rest, **more):
    if command == "stepi 0":
        raise gdb.error("injected too")
    return EXECUTE(command, *rest, **more)


gdb.execute = execute
"#;

/// An F10 that fails before the program runs is one of GDB itself. One that fails once it may have
/// run is over: the program stands where it did, the editor hears of that once, and the next key goes
/// on from there. It never goes on twice.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_an_f10_that_fails_never_goes_on_twice() {
    let _quiet = quiet();
    let bare = Bare::of(SCENES);
    let scene = ("rounds", "ROUND");
    let press = |hook: &str, keys: &[&'static str]| pressed(&bare, hook, scene, |_| {}, keys);
    let marks_and_messages = |walked: &Walked| {
        let told = "atc: F10 did not get to the next line";
        (walked.marks(), walked.output.matches(told).count())
    };

    let mut keys = vec!["next"; 6];
    keys.extend(["stepIn", "next", "stepOut", "continue"]);
    let hook = product(&failing(false));
    let (own, before) = (press(&gdb_itself(), &keys), press(&hook, &keys));
    assert_eq!(difference(&own, &before), None);
    assert_eq!(marks_and_messages(&before), (2, 0), "{:?}", before.chosen);

    // The first stop is the place where it began, told once more.
    let mut standing = at_scene(&bare, &gdb_itself(), scene.0, scene.1, &[]);
    let mut again = Stop::first();
    again.reason = "step".into();
    let stands = standing.seen("next", Some(again)).stop;
    drop(standing);
    let mut keys = vec!["stepIn", "stepOut"];
    keys.extend(["next"; 6]);
    keys.push("continue");
    let mut with_f10 = vec!["next"];
    with_f10.extend(&keys);
    let hook = product(&failing(true));
    let mut after = press(&hook, &with_f10);
    let first = after.seen.remove(0);
    assert_eq!((&first.stop, first.internal), (&stands, json!([])));
    // Without what was put in to let it fail.
    after.told_breakpoints.retain(|(_, number)| *number >= -1);
    assert_eq!(difference(&press(&gdb_itself(), &keys), &after), None);
    assert_eq!(marks_and_messages(&after), (3, 1), "{:?}", after.chosen);

    // GDB does not even tell where the program is, so for GDB it runs. Nothing more is tried, and Stop
    // works.
    let hook = product(&format!("{}\n{NO_PLACE}", failing(true)));
    for way in ["terminate", "disconnect"] {
        let mut stopped = at_scene(&bare, &hook, scene.0, scene.1, &[]);
        stopped.send("next");
        assert_eq!(stopped.stop_within(Duration::from_millis(700)), None);
        let output = stopped.output();
        let told = "atc: GDB cannot tell where the program is (injected too)";
        assert_eq!(output.matches(told).count(), 1, "{output}");
        let asked = Instant::now();
        if way == "terminate" {
            stopped.dap.send(way, json!({}));
            stopped.dap.event("exited");
        } else {
            stopped.dap.send(way, json!({"terminateDebuggee": true}));
            until("the end of GDB", SOON, || stopped.gdb.try_wait().unwrap());
        }
        eprintln!(
            "{way} after a failure without a place: {:?}",
            asked.elapsed()
        );
    }
}

/// A program for every key, with loops that are short, long, and called again.
const KEYS: &str = r#"#include <bits/stdc++.h>
using namespace std;
int f(int i) {
    int r = i * 3;
    return r; // IN
}
int main() {
    long long s = 0;
    for (int k = 0; k < 40; ++k) {
        for (int i = 0; i < 5; ++i) s += f(i); // LINE
        s += 1; // NEXT
    }
    s += 2; // LATER
    for (int j = 0; j < 2; ++j) for (long long i = 0; i < 4000000000LL; ++i) s += i; // LONG
    s = 1;
    return s == 0;
}
"#;

/// What came of all keys, one after the other, and of what atc showed at each stop.
struct Pressed {
    stops: Vec<(Seen, String)>,
    told_breakpoints: Vec<(String, i64)>,
    output: String,
    chosen: Vec<String>,
}

/// Starts `KEYS` with the variables of atc open, and presses F10, F11, Shift+F11, F5, pause, F5, and
/// Stop. The first F10 stops at a breakpoint of the user inside of the loop.
fn press_everything(bare: &Bare, hook: &str) -> Pressed {
    let at = |mark: &str| line_in(KEYS, mark);
    let mut watching = Watching::with(bare, hook, "", at("LINE"));
    let mut stops: Vec<(Seen, String)> = Vec::new();
    let mut look = |watching: &mut Watching, key: &'static str, stop: Option<Stop>| {
        let shown_now = until("the values of the stop", SOON, || {
            let snapshot = watching.snapshot();
            let is_new = snapshot.is_answered && watching.store.stop() == watching.stops;
            is_new.then_some(snapshot.reading)
        });
        let Reading::Current(values) = shown_now else {
            panic!("{shown_now:?}");
        };
        let shown_now = values.functions.iter().map(line_text).collect();
        let seen = watching.stopped.seen(key, stop);
        stops.push((seen, shown_now));
    };
    watching.set_lines(bare, &[at("LINE"), at("IN")]);
    look(&mut watching, "", Some(Stop::first()));
    let turns: [(&[&str], &[&'static str]); 5] = [
        (&["LINE", "IN"], &["next"]),
        (
            &["LINE"],
            &[
                "next", "next", "next", "stepIn", "stepIn", "stepOut", "next", "continue", "next",
                "next", "stepIn", "stepOut", "next",
            ],
        ),
        (&["LATER", "NEXT"], &["continue", "next", "next"]),
        (&["LATER"], &["continue", "next"]),
        (&[], &[]),
    ];
    for (marks, keys) in turns {
        let lines: Vec<_> = marks.iter().map(|mark| at(mark)).collect();
        watching.set_lines(bare, &lines);
        for mut key in keys {
            if *key == "stepOut" && watching.place().1 == 1 {
                key = &"next"; // GDB does not step out of `main`.
            }
            watching.send(key);
            let stop = watching.stop_within(WAIT);
            assert!(stop.is_some(), "no stop after {key}");
            look(&mut watching, key, stop);
        }
    }
    assert_eq!(watching.line(), i64::from(at("LONG")));
    watching.send("next");
    assert_eq!(watching.stop_within(Duration::from_millis(250)), None);
    let asked = Instant::now();
    watching.press("pause");
    let paused = asked.elapsed();
    watching.run_on(true);
    let asked = Instant::now();
    watching.stopped.dap.send("terminate", json!({}));
    watching.stopped.dap.event("exited");
    let ended = asked.elapsed();
    assert!(paused.max(ended) < Duration::from_secs(1));
    let state = watching.state();
    let chosen = state["chosen"].as_array().unwrap().iter();
    Pressed {
        stops,
        told_breakpoints: watching.stopped.told_breakpoints(),
        output: watching.stopped.output(),
        chosen: chosen.map(|one| one.as_str().unwrap().to_owned()).collect(),
    }
}

impl Pressed {
    fn marks(&self) -> usize {
        self.chosen.iter().filter(|one| *one == MARKS).count()
    }

    /// Everything that the editor and the user see is as in `own`.
    fn assert_same(&self, own: &Self, what: &str) {
        assert_eq!(self.stops.len(), own.stops.len(), "{what}");
        for (at, ((new, shown_new), (own, shown_own))) in
            self.stops.iter().zip(&own.stops).enumerate()
        {
            let new = (&new.stop, &new.user, &new.variables, shown_new);
            let own = (&own.stop, &own.user, &own.variables, shown_own);
            assert_eq!(new, own, "{what}, stop {at}");
        }
        assert_eq!(self.told_breakpoints, own.told_breakpoints, "{what}");
    }
}

/// `KEYS`, and what comes of its keys with GDB's own F10. Another build of it has other addresses.
fn keys_of_gdb_itself() -> (Bare, Pressed) {
    let bare = Bare::of(KEYS);
    let own = press_everything(&bare, &gdb_itself());
    (bare, own)
}

/// Text for `product`: GDB cannot remove a mark, and cannot switch it off either, or not see whether
/// it is still there.
const KEPT: [(&str, &str); 3] = [
    (
        "not removed",
        "
def refuse(*_):
    raise RuntimeError('injected')


Mark.delete = refuse
",
    ),
    (
        "neither removed nor switched off",
        "
def refuse(*_):
    raise RuntimeError('injected')


Mark.delete = refuse
Mark.enabled = property(lambda one: gdb.Breakpoint.enabled.__get__(one), refuse)
",
    ),
    (
        "not even known",
        "
def refuse(*_):
    raise RuntimeError('injected')


Mark.delete = Mark.is_valid = refuse
Mark.enabled = property(lambda one: gdb.Breakpoint.enabled.__get__(one), refuse)
",
    ),
];

/// A mark that GDB does not remove stops nothing. The user is told once, and F10 is that of GDB from
/// then on, until the next start, which is a new GDB.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_mark_that_gdb_keeps_changes_nothing_else() {
    let _quiet = quiet();
    side_by_side(&KEPT, keys_of_gdb_itself, |(bare, own), (what, added)| {
        // The second one is what a Restart starts: a new GDB with the same hook.
        for start in ["start", "start after Stop"] {
            let new = press_everything(bare, &product(added));
            new.assert_same(own, &format!("{what}, {start}"));
            assert_eq!(new.marks(), 1, "{what}: {:?}", new.chosen);
            let told = new
                .output
                .matches("atc: GDB kept a breakpoint of F10")
                .count();
            assert_eq!(told, 1, "{what}: {}", new.output);
            let kept = new
                .stops
                .iter()
                .filter(|(seen, _)| seen.internal != json!([]));
            eprintln!("{what}, {start}: a mark is left at {} stops", kept.count());
        }
    });
    let (bare, own) = keys_of_gdb_itself();
    let new = press_everything(&bare, &product(""));
    new.assert_same(&own, "nothing fails");
    assert!(new.marks() >= 5, "{:?}", new.chosen);
    assert!(!new.output.contains("atc: GDB"), "{}", new.output);
}

/// Text for `product`, with which GDB does not take the function number `at` of those that
/// `gdb_step.py` puts in, and with `is_stuck` none of those that are to be put back.
fn unusable(at: usize, way: &str, is_stuck: bool) -> String {
    let refuse = match way {
        "raises" => "raise RuntimeError('injected')",
        _ => "return",
    };
    match way {
        "no function" | "no module" => {
            let part = usize::from(way == "no function");
            format!(
                "
places = [list(place) for place in PLACES]
places[{at}][{part}] += '_gone'
PLACES = tuple(map(tuple, places))
"
            )
        }
        _ => format!(
            "
import types

put = [0]


class Stubborn(types.ModuleType):
    def __setattr__(self, name, value):
        if name in ('send_event', 'exec_and_expect_stop'):
            put[0] += 1
            if put[0] == {at} + 1 or ({is_stuck} and put[0] > {at} + 1):
                {refuse}
        super().__setattr__(name, value)


for module, _, _ in PLACES:
    importlib.import_module(module).__class__ = Stubborn
",
            is_stuck = if is_stuck { "True" } else { "False" }
        ),
    }
}

/// A GDB in which one of the three functions cannot be replaced: every key does what it does with
/// GDB itself, also after another start, the variables are there, and the user is told why F10 stays
/// slow.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_a_gdb_without_the_functions_for_f10_works_as_before() {
    let _quiet = quiet();
    let mut ways = Vec::new();
    for at in 0..3 {
        for (way, is_stuck) in [
            ("raises", false),
            ("raises", true),
            ("silent", false),
            ("silent", true),
            ("no function", false),
            ("no module", false),
        ] {
            ways.push((at, way, is_stuck));
        }
    }
    side_by_side(
        &ways,
        keys_of_gdb_itself,
        |(bare, own), (at, way, is_stuck)| {
            let what = format!("function {at}, {way}, stuck: {is_stuck}");
            let hook = product(&unusable(*at, way, *is_stuck));
            for _ in 0..if *way == "raises" { 2 } else { 1 } {
                let new = press_everything(bare, &hook);
                new.assert_same(own, &what);
                assert_eq!(new.chosen, Vec::<String>::new(), "{what}");
                let told = "atc: F10 on a loop written on one line stays slow: ";
                assert_eq!(
                    new.output.matches(told).count(),
                    1,
                    "{what}: {}",
                    new.output
                );
                assert!(new.stops.iter().all(|(seen, _)| seen.internal == json!([])));
            }
        },
    );
}

/// The source is changed after the start (`(outdated)` in VS Code): with more lines, fewer lines, and
/// another loop. F10 goes by the program that runs.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_goes_by_the_program_and_not_by_its_source() {
    let _quiet = quiet();
    let line = "for (int i = 0; i < 5; ++i) s += twice(i); // ROUND";
    let other = "for (int i = 0; i < 5; ++i) {\n            s += twice(i);\n        }";
    let changed = [
        ("more lines", format!("// one\n// two\n// three\n{SCENES}")),
        (
            "fewer lines",
            SCENES.lines().skip(20).collect::<Vec<_>>().join("\n"),
        ),
        ("another loop", SCENES.replace(line, other)),
        ("no loop", SCENES.replace(line, "s += 1;")),
        ("nothing", String::new()),
    ];
    side_by_side(
        &changed,
        || Bare::of(SCENES),
        |bare, (what, source)| {
            let keys = [
                "next", "next", "next", "next", "stepIn", "stepOut", "next", "continue",
            ];
            let press = |hook: &str| {
                std::fs::write(bare.root.join("A.cpp"), SCENES).unwrap();
                let change = |_: &mut Stopped| {
                    std::fs::write(bare.root.join("A.cpp"), source).unwrap();
                };
                pressed(bare, hook, ("rounds", "ROUND"), change, &keys)
            };
            let (own, new) = (press(&gdb_itself()), press(&product("")));
            assert_eq!(difference(&own, &new), None, "{what}");
            assert!(new.marks() >= 1, "{what}: {:?}", new.chosen);
        },
    );
}

/// While GDB is to stop when a variable changes, or is to run only one thread, F10 is its own.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_is_that_of_gdb_while_a_variable_is_watched() {
    let _quiet = quiet();
    let watched = "the user waits for a variable to change";
    let ways = [
        ("watch s if s > 20", watched),
        ("rwatch s if s > 20", watched),
        ("awatch s if s > 20", watched),
        (
            "python gdb.execute('watch s if s > 20'); gdb.execute('disable')",
            MARKS,
        ),
    ];
    side_by_side(
        &ways,
        || Bare::of(SCENES),
        |bare, (command, reason)| {
            let press = |hook: &str| {
                let prepare = |stopped: &mut Stopped| {
                    stopped.run(command).unwrap();
                };
                pressed(
                    bare,
                    hook,
                    ("rounds", "ROUND"),
                    prepare,
                    &["next", "next", "next"],
                )
            };
            let (own, new) = (press(&gdb_itself()), press(&product("")));
            assert_eq!(difference(&own, &new), None, "{command}");
            assert_eq!(new.chosen[0], *reason, "{command}");
            eprintln!("{command}: {:?}", own.seen[0].stop);
        },
    );

    // The editor asks for an F10 of one thread. GDB sets this for each F10, if it can: 17.2 does not.
    let bare = Bare::of(SCENES);
    let mut stopped = at_scene(&bare, &product(""), "rounds", "ROUND", &[]);
    let asked = json!({"threadId": stopped.thread, "singleThread": true});
    stopped.dap.send("next", asked);
    let stop = stopped.stop_within(WAIT).unwrap();
    let place = mark_at(SCENES, &stopped.frames()[0]["line"]);
    assert_eq!((stop.reason.as_str(), place.as_str()), ("step", "AFTER"));
    let is_locked = stopped.run("python print(gdb.parameter('scheduler-locking'))");
    let is_locked = is_locked.unwrap().trim() == "on";
    let chosen = stopped.state()["chosen"].clone();
    eprintln!("one thread: {is_locked}, {chosen}");
    let reason = if is_locked {
        "only one thread is to run"
    } else {
        MARKS
    };
    assert_eq!(chosen, json!([reason]));
}

/// More F10 come while one is on its way. GDB takes the next one once the program stands, or refuses
/// it, as with its own; none of them lets the program run past a stop. The editor hears of the same
/// breakpoints as with GDB's own, so of none of the marks.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_an_f10_during_an_f10_is_none() {
    let _quiet = quiet();
    let bare = Bare::of(SCENES);
    let mut done = Vec::new();
    for hook in [gdb_itself(), product("")] {
        let mut stopped = at_scene(&bare, &hook, "waits", "WAITS", &[]);
        let requests: Vec<_> = (0..4)
            .map(|_| {
                let request = stopped.send("next");
                std::thread::sleep(Duration::from_millis(20));
                request
            })
            .collect();
        let answers: Vec<_> = requests
            .into_iter()
            .map(|request| {
                let answer = stopped.dap.response(request);
                (answer["success"].clone(), answer["message"].clone())
            })
            .collect();
        let stop = stopped.stop_within(WAIT).unwrap();
        let line = stopped.frames()[0]["line"].clone();
        let more = stopped.stop_within(Duration::from_millis(300));
        let state = stopped.state();
        assert_eq!(state["internal"], json!([]));
        let told = stopped.told_breakpoints();
        eprintln!("{answers:?} {stop:?} {} {told:?}", state["chosen"]);
        done.push((answers, stop, mark_at(SCENES, &line), more, told));
    }
    assert_eq!(done[0], done[1]);
    assert_eq!((done[1].2.as_str(), &done[1].3), ("WAITED", &None));
}

/// Three other threads come by the ways out of the same line all the time.
const THREADS: &str = r#"#include <thread>
#include <vector>
volatile long long sink;
long long go(int n) {
    long long s = n; // BEGIN
    for (int k = 0; k < n; ++k) s += k; // LINE
    return s; // OUT
}
int main() {
    std::vector<std::thread> all;
    for (int t = 0; t < 3; ++t)
        all.emplace_back([] { for (;;) sink = sink + go(3); });
    long long s = 0;
    for (int k = 0; k < 1000000; ++k) {
        s += go(40); // CALL
    }
    return s == 0;
}
"#;

/// The marks are for the thread of the user. The others go by them, and no F10 ends in one of theirs
/// or somewhere else.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_is_not_disturbed_by_other_threads() {
    let _quiet = quiet();
    let bare = Bare::of(THREADS);
    let line = line_in(THREADS, "CALL");
    let mut stopped = Stopped::at_line(&bare, &product(""), "", line, |_| {});
    let main = stopped.thread;
    let end = Instant::now() + Duration::from_secs(8);
    let mut times = 0;
    while Instant::now() < end {
        for (key, reason, mark, calls) in [
            ("stepIn", "step", "BEGIN", 2),
            ("next", "step", "LINE", 2),
            ("next", "step", "OUT", 2),
            ("continue", "breakpoint", "CALL", 1),
        ] {
            stopped.send(key);
            let stop = stopped.stop_within(WAIT).unwrap();
            let frames = stopped.frames();
            let at = mark_at(THREADS, &frames[0]["line"]);
            assert_eq!(
                (
                    stop.reason.as_str(),
                    at.as_str(),
                    stopped.thread,
                    frames.len()
                ),
                (reason, mark, main, calls),
                "after {times}: {stop:?}"
            );
        }
        times += 1;
    }
    let state = stopped.state();
    let marks = state["chosen"].as_array().unwrap().iter();
    let marks = marks.filter(|one| **one == json!(MARKS)).count();
    eprintln!("{times} F10, {marks} with marks");
    assert_eq!(state["internal"], json!([]));
    assert!(times >= 100 && marks == times, "{times} {marks}");
}

/// Loops on one line that end their function with `return`. Whether the ways out are clear depends on
/// what the compiler makes of the end of the function.
const RETURNS: &str = r#"#include <bits/stdc++.h>
using namespace std;
int total = 0;
int plain(const int *p, int n, int x) {
    for (int i = 0; i < n; ++i) if (p[i] == x) return i; // PLAIN
    return -1; // PLAIN_NEXT
}
int before(const int *p, int n, int x) {
    vector<int> a(n, 1);
    for (int i = 0; i < n; ++i) if (p[i] == x) return i; // BEFORE
    return -a[0]; // BEFORE_NEXT
}
void unsaid(const int *p, int n, int x) {
    vector<int> a(n, 1);
    for (int i = 0; i < n; ++i) if (p[i] == x) return; // UNSAID
    total += a[0]; // UNSAID_NEXT
}
int after(const int *p, int n, int x) {
    vector<int> a(n, 1);
    for (int i = 0; i < n; ++i) if (p[i] == x) return i; // BOTH
    vector<int> b(n, 2); // BOTH_NEXT
    return -a[0] - b[0];
}
int main() {
    int p[] = {1, 2, 3, 4, 5}, x;
    string command;
    cin >> command >> x;
    if (command == "plain") total += plain(p, 5, x);
    if (command == "before") total += before(p, 5, x);
    if (command == "unsaid") unsaid(p, 5, x);
    if (command == "after") total += after(p, 5, x);
    return total == 1000; // END
}
"#;

/// F10 on such a line stops where that of GDB does, whether it returns or not, both where the marks
/// can be set and where they cannot. So does the way that the guide describes to leave the line:
/// Shift+F11 with breakpoints there and on the line behind it.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_on_a_loop_that_returns_stops_where_gdb_itself_does() {
    let _quiet = quiet();
    let ways = [
        ("plain", "PLAIN", true),
        ("before", "BEFORE", true),
        ("unsaid", "UNSAID", false),
        ("after", "BOTH", false),
    ];
    side_by_side(
        &ways,
        || Bare::of(RETURNS),
        |bare, (command, mark, has_marks)| {
            for x in [4, 9] {
                let line = line_in(RETURNS, mark);
                let next = line_in(RETURNS, &format!("{mark}_NEXT"));
                let press = |hook: &str, lines: &[u32], key: &'static str| {
                    let input = format!("{command} {x}\n");
                    let mut stopped = Stopped::at_line(bare, hook, &input, line, |_| {});
                    let lines: Vec<_> = lines.iter().map(|line| json!({"line": line})).collect();
                    stopped.set_all(bare, &lines);
                    let seen = vec![stopped.look_after(key), stopped.look_after("next")];
                    stopped.walked(seen)
                };
                let end = [line_in(RETURNS, "END")];
                let f10 = |hook: &str| press(hook, &end, "next");
                let (own, new) = (f10(&gdb_itself()), f10(&product("")));
                assert_eq!(difference(&own, &new), None, "{command} {x}");
                assert_eq!(new.chosen[0] == MARKS, *has_marks, "{:?}", new.chosen);

                let both = press(&product(""), &[line, next], "stepOut");
                let stop = &both.seen[0].stop;
                let is_in_main = stop.contains(" in main ");
                let is_behind = stop.contains(&format!("line {next} "));
                assert_eq!(
                    (is_in_main, is_behind),
                    (x == 4, x == 9),
                    "{command} {x}: {stop}"
                );
                eprintln!("{command} {x}: {:?}: {}", new.chosen[0], new.seen[0].stop);
            }
        },
    );
}

/// Loops with as many rounds as the input says.
const LENGTHS: &str = r#"#include <bits/stdc++.h>
using namespace std;
int main() {
    string command;
    int n;
    cin >> command >> n;
    long long sum = 0; // PLAIN
    if (command == "input") {
        vector<int> a(n);
        for (int i = 0; i < n; ++i) cin >> a[i]; // INPUT
        sum += a[n - 1]; // INPUT_NEXT
    }
    if (command == "table") {
        vector<long long> f(n + 1, 1);
        for (int i = 1; i <= n; ++i) f[i] = f[i - 1] * i % 998244353; // TABLE
        sum += f[n]; // TABLE_NEXT
    }
    if (command == "grid") {
        vector<vector<int>> g(n, vector<int>(n));
        for (int i = 0; i < n; ++i) for (int j = 0; j < n; ++j) cin >> g[i][j]; // GRID
        sum += g[n - 1][n - 1]; // GRID_NEXT
    }
    cout << sum << endl;
    for (int k = 0; k < 100; ++k) {
        sum += k; // LINES
        sum ^= 3;
        sum += 7;
    }
    return 0;
}
"#;

/// F10 takes about as long for a loop as the program does, however many rounds it has: 1,000 of them
/// took GDB itself 1 to 4 s. On a line without a loop it takes as long as that of GDB.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_on_a_loop_does_not_take_longer_with_more_rounds() {
    let _quiet = quiet();
    let bare = Bare::of(LENGTHS);
    for (command, mark, few, many) in [
        ("input", "INPUT", 1000, 50_000),
        ("table", "TABLE", 1000, 200_000),
        ("grid", "GRID", 100, 300),
    ] {
        let numbers = if command == "grid" { many * many } else { many };
        let mut took = Vec::new();
        for n in [few, many] {
            let input: String = (0..numbers).map(|one| format!("{} ", one % 1000)).collect();
            let input = format!("{command} {n}\n{input}\n");
            let line = line_in(LENGTHS, mark);
            let mut stopped = Stopped::at_line(&bare, &product(""), &input, line, |_| {});
            let asked = Instant::now();
            let stop = stopped.press_f10();
            took.push(asked.elapsed());
            assert_eq!(stop.reason, "step");
            let place = mark_at(LENGTHS, &stopped.frames()[0]["line"]);
            assert_eq!(place, format!("{mark}_NEXT"));
            assert_eq!(stopped.state()["chosen"], json!([MARKS]));
        }
        eprintln!(
            "{mark}: {few} rounds {:?}, {many} rounds {:?}",
            took[0], took[1]
        );
        assert!(
            took[0].max(took[1]) < Duration::from_millis(700),
            "{took:?}"
        );
    }

    let median = |hook: &str| {
        let line = line_in(LENGTHS, "LINES");
        let mut stopped = Stopped::at_line(&bare, hook, "none 1\n", line, |_| {});
        stopped.set_all(&bare, &[]);
        let mut took: Vec<_> = (0..300)
            .map(|_| {
                let asked = Instant::now();
                stopped.press_f10();
                asked.elapsed()
            })
            .collect();
        took.sort();
        took[took.len() / 2]
    };
    let (own, new) = (median(&gdb_itself()), median(&product("")));
    eprintln!("a line without a loop: GDB itself {own:?}, now {new:?}");
    assert!(new < own * 2 + Duration::from_millis(2), "{own:?} {new:?}");
}

/// A function that calls itself on the line gets no marks at all, and one that comes back to it
/// through something else gets them once: from the second F10 there on it is that of GDB.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_f10_in_a_recursion_is_that_of_gdb_from_the_second_one_on() {
    let _quiet = quiet();
    let again = "other calls of the function leave the line too";
    let bare = Bare::of(SLOW);
    let mut stopped = Stopped::at_line(
        &bare,
        &product(""),
        "search 40 3\n",
        line_in(SLOW, "SEARCH"),
        |_| {},
    );
    stopped.set_all(&bare, &[]);
    for _ in 0..4 {
        stopped.press_f10();
    }
    let chosen = stopped.state()["chosen"].clone();
    let chosen: Vec<_> = chosen.as_array().unwrap().iter().step_by(2).collect();
    assert_eq!(chosen, [MARKS, again]);
    drop(stopped);

    let (_, direct) = programs::PROGRAMS
        .iter()
        .find(|(name, _)| *name == "dfsfirst")
        .unwrap();
    let source = format!("{}{direct}", programs::HEAD);
    let walked = walk(&Bare::of(&source), &source, &product(""), Keys::OnlyF10, 60);
    let direct = "the line calls its own function";
    assert!(walked.chosen.iter().any(|one| one == direct));
    assert!(walked.chosen.iter().all(|one| one != again));
}

/// The comparison is worth something: it finds a hook that stops in whatever call comes by a mark.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_comparison_finds_a_stop_in_another_call() {
    let _quiet = quiet();
    let (_, source) = &programs_of(&programs::RECURSIONS[..1])[0];
    let source = &source.replace("// BP", "// COND v == 1");
    let bare = Bare::of(source);
    let any_call = product("def calling(_frame):\n    return current.frame\n");
    let run = |hook: &str| walk(&bare, source, hook, Keys::OnlyF10, 60);
    let found = difference(&run(&gdb_itself()), &run(&any_call));
    eprintln!("{found:?}");
    assert!(found.unwrap().contains("calls"));
}

/// Text for `product`: once in a run, the editor gets the value that a variable had at the stop before,
/// if there is one that `difference` looks at and that got another value. It says so.
const ONE_OLD_VALUE: &str = r#"
from gdb.dap.varref import VariableReference

SHOWN, before, old = VariableReference.to_object, {}, []


def shown(self):
    result = SHOWN(self)
    known = gdb.lookup_symbol(result.get("name", ""))[0]
    line = gdb.newest_frame().find_sal().line
    if old or "value" not in result or known is None or known.is_argument or known.line >= line:
        return result
    key = known.symtab.filename, known.line, known.name
    last = before.setdefault(key, result["value"])
    before[key] = result["value"]
    if last != result["value"]:
        old.append(key)
        result["value"] = last
        tell("one old value")
    return result


VariableReference.to_object = shown
"#;

/// It also finds a single old value of a variable among all stops of a program.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_comparison_finds_one_old_value() {
    let _quiet = quiet();
    let hooks = [gdb_itself(), product(ONE_OLD_VALUE)];
    let mixed = side_by_side(
        &programs_of(&programs::PROGRAMS[..17]),
        || (),
        |(), (name, source)| {
            let bare = Bare::of(source);
            let run = |hook: &str| walk(&bare, source, hook, Keys::OnlyF10, 60);
            let (own, new) = (run(&hooks[0]), run(&hooks[1]));
            let is_mixed = new.output.contains("atc: one old value");
            let stops = own.seen.iter().zip(&new.seen);
            let different = stops.filter(|(own, new)| own.expected() != new.expected());
            assert_eq!(different.count(), usize::from(is_mixed), "{name}");
            assert_eq!(difference(&own, &new).is_some(), is_mixed, "{name}");
            is_mixed
        },
    );
    let mixed = mixed.into_iter().filter(|is_mixed| *is_mixed).count();
    eprintln!("one old value in {mixed} programs, and found in all of them");
    assert!(mixed >= 10, "{mixed}");
}

/// F10 on a line whose code does not say where it is left, or is too long to look at, is that of GDB.
/// Where it stops is compared with the other programs.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_f10_is_that_of_gdb_where_the_code_is_unclear() {
    let _quiet = quiet();
    let ways = [
        ("computed", "where a jump leads is not in the code"),
        ("toolong", "the line has too much code"),
    ];
    for (name, reason) in ways {
        let programs = programs::PROGRAMS.iter();
        let (_, body) = programs.clone().find(|known| known.0 == name).unwrap();
        let source = format!("{}{body}", programs::HEAD);
        let walked = walk(&Bare::of(&source), &source, &product(""), Keys::OnlyF10, 60);
        eprintln!("{name}: {:?}", walked.chosen);
        assert_eq!(walked.marks(), 0, "{name}");
        assert!(walked.chosen.iter().any(|one| one == reason), "{name}");
    }
}

/// What a loop on one line declares there. Every F10 on it goes on to the next round. The forms that atc
/// does not show in the middle of the loop, as a `string` in the head of a `for ( )`, are not in it
/// (chapter 21.7 of DBG1_WINDOWS_SPEC.md).
const ROUNDS: &str = r#"#include <bits/stdc++.h>
using namespace std;
vector<string> words = {"abc", "de"};
long long f(int a, int b) {
    long long r = a * 100 + b; // IN
    return r;
}
int main() {
    long long s = 0; // BEGIN
    for (int i = 0; i < 4; ++i) s += f(i, 0);
    for (int i = 1; i < 3; ++i) for (int j = 5; j < 7; ++j) s += f(i, j);
    for (int i = 0; i < 3; ++i) { int x = i * i + 7; s += f(x, i); }
    for (int v : {30, 10, 20}) s += f(v, 0);
    for (int i = 0; i < 3; ++i) { string t(i + 1, 'x'); s += f(t.size(), i); }
    for (string t : words) s += f(t.size(), 0);
    return s == 0;
}
"#;

/// The variables that are declared on the line of `ROUNDS` in each of its rounds.
const ROUNDS_SHOW: [&str; 19] = [
    "i=0",
    "i=1",
    "i=2",
    "i=3",
    "i=1 j=5",
    "i=1 j=6",
    "i=2 j=5",
    "i=2 j=6",
    "i=0 x=7",
    "i=1 x=8",
    "i=2 x=11",
    "v=30",
    "v=10",
    "v=20",
    "i=0 t=\"x\"",
    "i=1 t=\"xx\"",
    "i=2 t=\"xxx\"",
    "t=\"abc\"",
    "t=\"de\"",
];

/// What is declared on the line where the program stops is left out where stops are compared (`Local`),
/// also the counter of a loop on one line. In the middle of such a loop, once in the function that it
/// calls and once behind that call, it has the value of this round and no older one: for atc and for
/// the editor, and after F10 with marks.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_update_variables_of_a_loop_on_one_line_have_the_values_of_their_round() {
    let _quiet = quiet();
    let bare = Bare::of(ROUNDS);
    let mut watching = Watching::with(&bare, &product(""), "", line_in(ROUNDS, "BEGIN"));
    watching.set_lines(&bare, &[line_in(ROUNDS, "IN")]);
    let shown_of_main = |watching: &mut Watching, function: usize| {
        let values = until("the values of the stop", SOON, || {
            let snapshot = watching.snapshot();
            let is_new = snapshot.is_answered && watching.store.stop() == watching.stops;
            is_new.then_some(snapshot.reading)
        });
        let Reading::Current(values) = values else {
            panic!("{values:?}");
        };
        let text = line_text(&values.functions[function]);
        // `s` is there before every loop.
        text.strip_prefix("main: s=")
            .and_then(|text| text.split_once(' '))
            .unwrap_or_else(|| panic!("{text}"))
            .1
            .to_owned()
    };
    let mut stops = 0;
    for wanted in ROUNDS_SHOW {
        // From behind the call in the round before, or from the line before the loop, to the next one.
        while watching.press("next").breakpoints.is_null() {
            assert_eq!(watching.place().1, 1, "{wanted}");
        }
        assert_eq!(watching.line(), i64::from(line_in(ROUNDS, "IN")));
        assert_eq!(shown_of_main(&mut watching, 1), wanted, "in the function");
        let stop = watching.press("stepOut");
        assert_eq!(shown_of_main(&mut watching, 0), wanted, "behind the call");
        let seen = watching.stopped.seen("stepOut", Some(stop));
        for one in wanted.split(' ') {
            let (name, value) = one.split_once('=').unwrap();
            let found = seen.variables.iter().find(|known| known.name == name);
            let found = found.unwrap_or_else(|| panic!("no {name}: {seen:?}"));
            assert_eq!(found.value, value, "{name} for the editor, {wanted}");
            assert!(found.may_be_unset, "{name} is compared elsewhere");
        }
        stops += 2;
    }
    let chosen = watching.state()["chosen"].clone();
    let chosen = chosen.as_array().unwrap().iter();
    let marked = chosen.filter(|one| *one == MARKS).count();
    eprintln!("{stops} stops in the middle of a loop, {marked} F10 with marks");
    assert!(marked >= ROUNDS_SHOW.len(), "{marked}");
}
