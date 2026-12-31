//! DBG1-WD on a real machine: the owner of a session, `atc debugger adapter-host` of the built
//! atc.exe, GDB with its launch hook, and a C++ program that atc built for debugging. This test plays
//! the editor (DBG1-WE brings the real one): it claims the session, starts the host, speaks the
//! debug protocol with it as VS Code does, and writes the notices that the extension writes. The
//! owner runs in this process from `start_with`, with GDB, which `adapter::select` chooses on
//! Windows, and with a state directory of the test.
//!
//! They need MSYS2's g++ and GDB on `PATH`, and the atc.exe of these sources:
//!
//! ```text
//! cargo build --locked --all-features
//! cargo test --locked --all-features --bin atc gdb_ -- --ignored --test-threads=1
//! ```
//!
//! The tests ask cargo for that atc.exe, once, when the first of them needs it, and cargo makes it if
//! it is missing or older than its sources. From the start of the second command to its end:
//!
//! - Change no source. If one is saved while the tests are compiled, the tests can be of the old
//!   sources and atc.exe of the new ones, and they can succeed all the same.
//! - Run no other `cargo build`, `cargo test`, or the like that writes to the same target directory.
//!   The tests remember only where atc.exe is, so another build can replace it under them.
//!
//! Nothing here notices either of them.
//!
//! Only the tests whose names start with `gdb_` need any of this. The others here run everywhere.

use super::*;
use crate::debugger::bridge::ProcessId;
use crate::debugger::bridge::{AdapterProcess, AdapterResult, EditorEvent, EditorNotice, Go, STOP};
use crate::debugger::owner::tests_support::published;
use crate::debugger::owner::{SessionHandle, read_source, start_with};
use crate::debugger::platform::test_support::{
    Helper, Member, idle_program, quiet, system_program,
};
use crate::debugger::platform::{Ending, job_name, pipe_name, try_assign};
use crate::debugger::types::{Completion, EndKind, EndReason, Event, SourceContent, StartRequest};
use crate::model::{Contest, Problem, Sample};
use crate::source_name::SourceName;
use crate::workspace;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver};

const WAIT: Duration = Duration::from_secs(60);
const STATE: &[&str] = &["atc", "debugger"];
const INSTANCE: &str = "gdb-test-window";
const IGNORED: &str = "needs MSYS2's g++ and GDB and a built atc.exe; see the module";

/// The program. Each sample gives it a command; the marks name lines for breakpoints.
const SOURCE: &str = r#"#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <bits/stdc++.h>
using namespace std;

struct Early {
    Early() {
        if (getenv("ATC_DEBUGGER_NONCE") || getenv("ATC_DEBUGGER_SESSION")) fputs("hook variables leaked\n", stderr);
        fputs("constructor\n", stderr); // CONSTRUCTOR
    }
} early;

int deepen(int depth) {
    volatile int room[64];
    room[depth % 64] = depth;
    if (depth < 0) return 0;
    return deepen(depth + 1) + room[depth % 64];
}

int main() { // MAIN
    { ofstream("reached-main.txt") << GetCurrentProcessId(); }
    string command;
    cin >> command;
    vector<int> numbers{1, 2, 3};
    map<string, int> named{{"a", 1}, {"b", 2}};
    set<int> unique{5, 6};
    unordered_map<int, int> table{{1, 10}, {2, 20}, {3, 30}};
    int total = 0;
    for (int number : numbers) total += number; // BREAK
    cout << "out " << command << ' ' << total << endl; // AFTER
    cerr << "err " << command << endl;
    if (command == "exit7") return 7;
    if (command == "exit1") return 1;
    if (command == "abort") abort();
    if (command == "divide") { volatile int zero = 0; total /= zero; }
    if (command == "recurse") total = deepen(total);
    if (command == "once" && !ifstream("crashed-once.txt")) {
        { ofstream("crashed-once.txt") << 1; }
        volatile int *nowhere = nullptr;
        *nowhere = 1;
    }
    if (command == "segv") { volatile int *nowhere = nullptr; *nowhere = 1; }
    if (command == "spawn") {
        STARTUPINFOA startup{};
        startup.cb = sizeof startup;
        PROCESS_INFORMATION made{};
        char line[] = "ping -n 30 127.0.0.1";
        if (CreateProcessA(nullptr, line, nullptr, nullptr, FALSE, CREATE_NO_WINDOW, nullptr, nullptr, &startup, &made)) {
            cout << "child " << made.dwProcessId << endl;
            CloseHandle(made.hThread);
            CloseHandle(made.hProcess);
        }
    }
    if (command == "loop") for (;;) Sleep(10);
    return 0;
}
"#;

/// The commands of the samples, sample 1 first.
const SAMPLES: [&str; 10] = [
    "plain", "exit7", "abort", "segv", "spawn", "loop", "exit1", "divide", "recurse",
    // Crashes only in its first run.
    "once",
];

/// What the program writes in its working directory once it reached `main`.
const MARK: &str = "reached-main.txt";

fn line_of(mark: &str) -> u32 {
    line_in(SOURCE, mark)
}

fn line_in(source: &str, mark: &str) -> u32 {
    let index = source
        .lines()
        .position(|line| line.ends_with(&format!("// {mark}")))
        .unwrap();
    u32::try_from(index).unwrap() + 1
}

fn until<T>(what: &str, limit: Duration, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

/// The atc.exe of the sources. Cargo is asked for it once, and a failure is remembered as well: every
/// test of this process that needs it then fails with the same reason.
fn built_atc() -> PathBuf {
    static BUILT: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    match BUILT.get_or_init(build_atc) {
        Ok(atc) => atc.clone(),
        Err(reason) => panic!("{reason}"),
    }
}

/// Lets the cargo that made this test build atc.exe, which does nothing if it is up to date, and say
/// where it is. Where cargo puts the tests themselves is no promise, and has changed (cargo 1.100),
/// so atc.exe is not looked for from there. What cargo has to say goes to the screen as it comes.
fn build_atc() -> Result<PathBuf, String> {
    let output = Command::new(env!("CARGO"))
        .args(["build", "--locked", "--all-features", "--bin", "atc"])
        .arg("--message-format=json-render-diagnostics")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("atc.exe cannot be built: cargo cannot be run: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "atc.exe cannot be built: cargo ended with {}; its output above says why",
            output.status
        ));
    }
    atc_in(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| "cargo built atc.exe, but did not say where it is".to_owned())
}

/// Where atc.exe is, from the messages of cargo: one JSON object in each line.
fn atc_in(messages: &str) -> Option<PathBuf> {
    messages.lines().find_map(|line| {
        let message: Value = serde_json::from_str(line).ok()?;
        if message["reason"] != "compiler-artifact" || message["target"]["name"] != "atc" {
            return None;
        }
        message["executable"].as_str().map(PathBuf::from)
    })
}

/// A contest with problem A, one sample for each command, and the program as `A.cpp`.
fn make_contest(root: &Path) -> PathBuf {
    let destination = root.join("contest");
    std::fs::create_dir_all(destination.join(".atc")).unwrap();
    let problem = Problem {
        index: "A".into(),
        title: "A".into(),
        task_id: "abc123_a".into(),
        url: "https://atcoder.jp/contests/abc123/tasks/abc123_a".into(),
        sample_count: SAMPLES.len(),
    };
    workspace::save_metadata(
        &destination,
        &Contest {
            contest_id: "abc123".into(),
            problems: vec![problem.clone()],
        },
    )
    .unwrap();
    let samples = SAMPLES.map(|command| Sample {
        input: format!("{command}\n"),
        output: String::new(),
    });
    workspace::save_samples(&destination, &problem, &samples).unwrap();
    std::fs::write(destination.join("A.cpp"), SOURCE).unwrap();
    destination
}

fn start_request(destination: &Path, command: &str) -> StartRequest {
    let contest = workspace::load_metadata(destination).unwrap();
    let sample = SAMPLES.iter().position(|known| *known == command).unwrap() + 1;
    let runner = crate::config::RunnerConfig {
        compile_timeout_seconds: 120.0,
        ..crate::config::RunnerConfig::default()
    };
    StartRequest {
        target: crate::debugger::types::DebugTarget {
            contest_directory: destination.to_path_buf(),
            contest_id: contest.contest_id.clone(),
            labels: vec!["A".into()],
            problem: contest.problems[0].clone(),
            source: SourceName::fixture(&["A"], "A.cpp"),
        },
        sample: NonZeroUsize::new(sample).unwrap(),
        runner,
    }
}

/// A machine with a contest, a state directory, and an editor window that shows the contest.
struct Machine {
    temp: tempfile::TempDir,
    base: PathBuf,
    contest: PathBuf,
    atc: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let atc = built_atc();
        // A space in every path that GDB gets.
        let temp = tempfile::Builder::new()
            .prefix("atc gdb ")
            .tempdir()
            .unwrap();
        let base = temp.path().join("state");
        std::fs::create_dir(&base).unwrap();
        let contest = make_contest(temp.path());
        let machine = Self {
            temp,
            base,
            contest,
            atc,
        };
        machine.register_editor();
        machine
    }

    fn store(&self) -> Store {
        Store::open_at(&self.base, STATE).unwrap()
    }

    fn tool_contest(&self) -> PathBuf {
        tool_path::of_existing(&self.contest).unwrap().unwrap()
    }

    /// This process is the editor window, as the extension registers it.
    fn register_editor(&self) {
        let registration = json!({
            "protocol": PROTOCOL,
            "instance": INSTANCE,
            "version": "0.0.0-test",
            "pid": std::process::id(),
            "workspaceFolders": [self.tool_contest()],
        });
        self.store()
            .editors
            .publish(&format!("{INSTANCE}.json"), &registration)
            .unwrap();
    }

    fn remove_mark(&self) {
        let _ = std::fs::remove_file(self.contest.join(MARK));
    }

    fn reached_main(&self) -> bool {
        self.contest.join(MARK).exists()
    }

    /// Starts a session with GDB for the sample of `command`, as `atc debugger start` does.
    fn start(&self, command: &str) -> Session<'_> {
        self.remove_mark();
        let request = start_request(&self.contest, command);
        let handle = start_with(request, AdapterKind::Gdb, self.base.clone(), STATE, None).unwrap();
        let notes =
            published(&handle).unwrap_or_else(|error| panic!("the session did not start: {error}"));
        let names = self.store().requests.names().unwrap();
        let id = names
            .iter()
            .find_map(|name| name.strip_suffix(".json")?.parse::<SessionId>().ok())
            .unwrap();
        let mut session = self.session(id);
        session.handle = Some(handle);
        session.notes = notes;
        session
    }

    /// The session `id`, whose owner runs elsewhere.
    fn session(&self, id: SessionId) -> Session<'_> {
        Session {
            machine: self,
            handle: None,
            id,
            events: Vec::new(),
            notices: 0,
            starts: 0,
            notes: Vec::new(),
        }
    }

    /// `atc` of this build with the state of this machine.
    fn atc(&self) -> Command {
        let mut command = Command::new(&self.atc);
        command
            .env("LOCALAPPDATA", &self.base)
            .current_dir(self.temp.path());
        command
    }
}

struct Session<'a> {
    machine: &'a Machine,
    /// None where the owner runs in another process.
    handle: Option<SessionHandle>,
    id: SessionId,
    events: Vec<Event>,
    notices: u32,
    starts: u32,
    notes: Vec<String>,
}

impl Session<'_> {
    /// The directories of the session, opened again for each look. Another program can keep one of
    /// them from being opened for a moment (a sharing violation, seen once in DBG1-WF): the test
    /// looks again, briefly. The owner keeps its own handles and never opens them again.
    fn files(&self) -> SessionDir {
        self.open()
            .unwrap_or_else(|error| panic!("the session cannot be opened: {error}"))
    }

    fn open(&self) -> io::Result<SessionDir> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match SessionDir::open(&self.machine.store().sessions, &self.id) {
                Err(error) if error.raw_os_error() == Some(32) && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                opened => return opened,
            }
        }
    }

    /// Whether atc removed the session. It first moves the whole directory away.
    fn is_removed(&self) -> bool {
        let names = self.machine.store().sessions.names().unwrap();
        !names.iter().any(|name| name == self.id.as_str())
    }

    /// The session in the form for tools, as the extension names it (`realpathSync.native`).
    fn tool_directory(&self) -> PathBuf {
        tool_path::of_existing(self.files().root.path())
            .unwrap()
            .unwrap()
    }

    /// What `atc debugger check` says, and then the claim, as the extension does.
    fn claim(&self) {
        let output = self
            .machine
            .atc()
            .args(["debugger", "check", "--session", self.id.as_str()])
            .output()
            .unwrap();
        let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(answer["status"], "ready", "{answer}");
        let claim = Claim {
            session: self.id.clone(),
            instance: INSTANCE.parse().unwrap(),
        };
        self.files().root.publish(CLAIM, &claim).unwrap();
    }

    /// The host of the next adapter, as VS Code starts it for the extension.
    fn adapter(&mut self) -> Adapter {
        self.adapter_with(&[])
    }

    /// As `adapter`, with more variables in the environment of the host.
    fn adapter_with(&mut self, environment: &[(&str, &Path)]) -> Adapter {
        self.starts += 1;
        let mut child = self
            .machine
            .atc()
            .envs(environment.iter().copied())
            .args(["debugger", "adapter-host", "--session", self.id.as_str()])
            .args(["--instance", INSTANCE, "--start", &self.starts.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let errors = lines(child.stderr.take().unwrap());
        let dap = Dap::new(child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Adapter {
            child,
            start: self.starts,
            dap,
            errors,
        }
    }

    fn notice(&mut self, start: u32, event: EditorEvent) {
        self.told(start, event, false);
    }

    /// `certain` as the extension marks it (DBG1_WINDOWS_SPEC.md 4.5).
    fn told(&mut self, start: u32, event: EditorEvent, certain: bool) {
        self.tell(start, event, certain)
            .unwrap_or_else(|error| panic!("a notice cannot be written: {error}"));
    }

    /// The last notice: the debug session of the editor is over. It comes after the end of the
    /// adapter, which is enough for atc to end the session and to remove it, so on a busy PC there
    /// may be nothing left to write to. Only this notice may find that; how the session ended is
    /// checked with its completion.
    fn ended(&mut self, start: u32) {
        if let Err(error) = self.tell(start, EditorEvent::Ended, false) {
            assert!(
                self.is_removed(),
                "the last notice cannot be written: {error}"
            );
        }
    }

    fn tell(&mut self, start: u32, event: EditorEvent, certain: bool) -> io::Result<()> {
        self.notices += 1;
        let notice = EditorNotice {
            start: EditorStart(start),
            certain,
            launch_failed: false,
            event,
        };
        self.open()?
            .status
            .publish(&format!("{}.json", self.notices), &notice)
    }

    /// `args` as the extension builds them (DBG1_WINDOWS_SPEC.md 5.2, item 1).
    fn redirections(&self) -> String {
        format!(
            r#"< "{}" > {} 2> {}"#,
            self.tool_directory().join(SessionDir::INPUT).display(),
            pipe_name(&self.id, Stream::Stdout),
            pipe_name(&self.id, Stream::Stderr)
        )
    }

    fn program(&self) -> PathBuf {
        self.tool_directory().join("program").join(PROGRAM)
    }

    /// Starts the program in `adapter` with `args`, with breakpoints at `lines` of `A.cpp`.
    fn launch_with(&self, adapter: &mut Adapter, args: &str, lines: &[u32]) -> Value {
        adapter.dap.request(
            "initialize",
            json!({"clientID": "atc-test", "adapterID": "atc", "linesStartAt1": true,
                   "columnsStartAt1": true, "pathFormat": "path"}),
        );
        adapter.dap.event("initialized");
        let launch = adapter.dap.send(
            "launch",
            json!({"program": self.program(), "args": args, "cwd": self.machine.tool_contest()}),
        );
        let breakpoints = adapter.set_breakpoints(&self.machine.tool_contest(), lines);
        adapter.dap.request("configurationDone", json!({}));
        let launched = adapter.dap.response(launch);
        assert_eq!(launched["success"], true, "{launched}");
        breakpoints
    }

    fn launch(&self, adapter: &mut Adapter, lines: &[u32]) -> Value {
        self.launch_with(adapter, &self.redirections(), lines)
    }

    /// The program reported its end: the extension passes the exit code on. It is `certain` unless
    /// the editor told the adapter to end before.
    fn exited(&mut self, adapter: &mut Adapter, certain: bool) -> i64 {
        let event = adapter.dap.event("exited");
        let exit_code = event["body"]["exitCode"].as_i64().unwrap();
        let event = EditorEvent::Exited {
            restarts: 0,
            exit_code,
        };
        self.told(adapter.start, event, certain);
        exit_code
    }

    /// The program stopped because it crashed, and the user continues it to its end. It stops at the
    /// same place once more on the way.
    fn continue_a_crash(&mut self, adapter: &mut Adapter) {
        for _ in 0..2 {
            let stopped = adapter.dap.event("stopped");
            assert_eq!(stopped["body"]["reason"], "signal", "{stopped}");
            adapter.proceed(stopped["body"]["threadId"].as_i64().unwrap());
        }
    }

    /// What was told about the ends of runs.
    fn ends(&self) -> Vec<Event> {
        let ends = self.events.iter().filter(|event| {
            matches!(
                event,
                Event::Exited { .. } | Event::ExitUnknown { .. } | Event::Stopped { .. }
            )
        });
        ends.cloned().collect()
    }

    /// VS Code ends the adapter after `terminated`: the extension announces it first.
    fn disconnect(&mut self, adapter: &mut Adapter) {
        self.notice(adapter.start, EditorEvent::Disconnecting);
        adapter.dap.send("disconnect", json!({"restart": false}));
        adapter.wait_end();
        self.ended(adapter.start);
    }

    /// The Stop button: `terminate`, then `disconnect` once the adapter says that it is over.
    fn stop(&mut self, adapter: &mut Adapter) {
        self.told(adapter.start, EditorEvent::Disconnecting, true);
        adapter.dap.send("terminate", json!({}));
        adapter.dap.event("terminated");
        adapter.dap.send("disconnect", json!({"restart": false}));
        adapter.wait_end();
        self.ended(adapter.start);
    }

    /// The Restart button with GDB: this adapter ends, and VS Code starts another one.
    fn restart(&mut self, adapter: &mut Adapter) {
        self.notice(adapter.start, EditorEvent::RestartRequested { restarts: 0 });
        adapter.dap.send("terminate", json!({"restart": true}));
        // The extension passes on the exit code of the run that ends; atc does not show it.
        self.exited(adapter, false);
        adapter.dap.event("terminated");
        adapter.dap.send("disconnect", json!({"restart": false}));
        adapter.wait_end();
    }

    /// The program ran to its end, and the editor ended its debug session.
    fn run_to_end(&mut self, adapter: &mut Adapter) -> i64 {
        let code = self.exited(adapter, true);
        adapter.dap.event("terminated");
        self.disconnect(adapter);
        code
    }

    /// Waits for the end of the session, and keeps every event on the way.
    fn completion(&mut self) -> Completion {
        let deadline = Instant::now() + WAIT;
        loop {
            match self.handle().next_event(Duration::from_millis(10)) {
                Some(Event::Completed(completion)) => return completion,
                Some(event) => self.events.push(event),
                None => assert!(Instant::now() < deadline, "the session did not end"),
            }
        }
    }

    fn output(&self, generation: u32, stream: Stream) -> String {
        self.handle()
            .output(ExecutionGeneration(generation), stream, 0, 1 << 20)
            .map(|chunk| text(&chunk.bytes))
            .unwrap_or_default()
    }

    fn wait_for_output(&self, generation: u32, stream: Stream, expected: &str) {
        until("output", WAIT, || {
            self.output(generation, stream)
                .contains(expected)
                .then_some(())
        });
    }

    fn end(&self) {
        self.handle().end_handle().end();
    }

    fn handle(&self) -> &SessionHandle {
        self.handle.as_ref().unwrap()
    }

    /// Whether atc asked the editor to stop, or the session is gone already.
    fn stop_was_asked(&self) -> bool {
        SessionDir::open(&self.machine.store().sessions, &self.id)
            .map(|directory| directory.root.contains(STOP).unwrap_or(true))
            .unwrap_or(true)
    }

    /// What the hook recorded about the first run, looking for `limit` at most: whether it recorded
    /// the program, and why it gave up, if it did. Read while the session exists.
    fn observe_launch(&self, limit: Duration) -> (bool, Option<String>) {
        let deadline = Instant::now() + limit;
        let (mut launched, mut failed) = (false, None);
        while Instant::now() < deadline && failed.is_none() {
            let Ok(directory) = SessionDir::open(&self.machine.store().sessions, &self.id) else {
                break;
            };
            launched |= directory
                .generations
                .read::<Launched>(&numbered(1, "launched"))
                .is_ok_and(|launched| launched.is_some());
            failed = directory
                .generations
                .read::<Failed>(&numbered(1, "failed"))
                .ok()
                .flatten()
                .map(|failed| failed.message);
            std::thread::sleep(Duration::from_millis(20));
        }
        (launched, failed)
    }

    /// The editor answers the request of atc to stop, as the extension does, once it comes.
    fn stop_when_asked(&mut self, adapter: &mut Adapter) {
        until("the request to stop", WAIT, || {
            self.stop_was_asked().then_some(())
        });
        self.notice(adapter.start, EditorEvent::Disconnecting);
        adapter.dap.send("terminate", json!({}));
        adapter.dap.event_within("terminated", WAIT);
        adapter.dap.send("disconnect", json!({"restart": false}));
        adapter.wait_end();
        self.ended(adapter.start);
    }

    /// The process that the host of `adapter` started: GDB.
    fn gdb(&self, adapter: u32) -> Process {
        let recorded = until("the record of GDB", WAIT, || {
            self.files()
                .adapters
                .read::<AdapterProcess>(&numbered(adapter, "process"))
                .unwrap()
        });
        Process::find(recorded.process).unwrap().unwrap()
    }

    fn assert_removed(&self) {
        let store = self.machine.store();
        assert!(store.sessions.names().unwrap().is_empty());
        assert!(store.partial.names().unwrap().is_empty());
        assert!(store.requests.names().unwrap().is_empty());
    }
}

/// An adapter host that this test started as the editor.
struct Adapter {
    child: Child,
    start: u32,
    dap: Dap,
    errors: Receiver<String>,
}

impl Adapter {
    fn set_breakpoints(&mut self, contest: &Path, lines: &[u32]) -> Value {
        let breakpoints = lines.iter().map(|line| json!({"line": line}));
        let response = self.dap.request(
            "setBreakpoints",
            json!({"source": {"path": contest.join("A.cpp")},
                   "breakpoints": breakpoints.collect::<Vec<_>>()}),
        );
        assert_eq!(response["success"], true, "{response}");
        response
    }

    /// Waits until the adapter has stopped at `line`, and returns the event.
    fn stopped_at(&mut self, line: u32) -> Value {
        let stopped = self.dap.event("stopped");
        let thread = stopped["body"]["threadId"].as_i64().unwrap();
        let trace = self.dap.request("stackTrace", json!({"threadId": thread}));
        let frame = &trace["body"]["stackFrames"][0];
        assert_eq!(frame["line"], line, "{trace}");
        stopped
    }

    fn top_frame(&mut self, thread: i64) -> Value {
        let trace = self.dap.request("stackTrace", json!({"threadId": thread}));
        trace["body"]["stackFrames"][0].clone()
    }

    /// The variables that `reference` names, by name.
    fn variables(&mut self, reference: i64) -> Vec<Value> {
        let response = self
            .dap
            .request("variables", json!({"variablesReference": reference}));
        assert_eq!(response["success"], true, "{response}");
        response["body"]["variables"].as_array().unwrap().clone()
    }

    fn proceed(&mut self, thread: i64) {
        self.dap.request("continue", json!({"threadId": thread}));
    }

    /// The host ends after its adapter, and so does the protocol.
    fn wait_end(&mut self) -> Option<i32> {
        assert!(self.dap.closed(WAIT), "the adapter did not end");
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            assert!(Instant::now() < deadline, "the host did not end");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn host_errors(&self) -> Vec<String> {
        self.errors.try_iter().collect()
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        self.kill();
    }
}

fn lines(source: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(source).lines() {
            let Ok(line) = line else { break };
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    receiver
}

/// The debug protocol, from the side of the editor.
struct Dap {
    input: Option<ChildStdin>,
    messages: Receiver<Value>,
    seq: i64,
    events: VecDeque<Value>,
    responses: Vec<Value>,
    ended: bool,
}

impl Dap {
    fn new(input: ChildStdin, output: impl std::io::Read + Send + 'static) -> Self {
        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let mut length = None;
                loop {
                    let mut line = String::new();
                    if output.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = value.parse::<usize>().ok();
                    }
                }
                let mut body = vec![0; length.unwrap()];
                if output.read_exact(&mut body).is_err() {
                    return;
                }
                if sender.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    return;
                }
            }
        });
        Self {
            input: Some(input),
            messages,
            seq: 0,
            events: VecDeque::new(),
            responses: Vec::new(),
            ended: false,
        }
    }

    fn send(&mut self, command: &str, arguments: Value) -> i64 {
        self.seq += 1;
        let message =
            json!({"seq": self.seq, "type": "request", "command": command, "arguments": arguments});
        let body = serde_json::to_vec(&message).unwrap();
        if let Some(input) = self.input.as_mut() {
            let header = format!("Content-Length: {}\r\n\r\n", body.len());
            // An adapter that is gone takes nothing; the test sees its end elsewhere.
            let _ = input
                .write_all(header.as_bytes())
                .and_then(|()| input.write_all(&body))
                .and_then(|()| input.flush());
        }
        self.seq
    }

    /// Takes in what came, waiting at most `limit` for something. Whether the stream is still open.
    fn receive(&mut self, limit: Duration) -> bool {
        match self.messages.recv_timeout(limit) {
            Ok(message) => {
                match message["type"].as_str() {
                    Some("event") => self.events.push_back(message),
                    Some("response") => self.responses.push(message),
                    _ => {}
                }
                true
            }
            Err(mpsc::RecvTimeoutError::Timeout) => true,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.ended = true;
                false
            }
        }
    }

    fn response(&mut self, seq: i64) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(index) = self
                .responses
                .iter()
                .position(|response| response["request_seq"] == seq)
            {
                return self.responses.remove(index);
            }
            assert!(
                self.receive(Duration::from_millis(50)),
                "the adapter ended before it answered request {seq}"
            );
            assert!(Instant::now() < deadline, "no answer to request {seq}");
        }
    }

    fn request(&mut self, command: &str, arguments: Value) -> Value {
        let seq = self.send(command, arguments);
        self.response(seq)
    }

    /// The answer to request `seq` if it comes within `limit`.
    fn response_within(&mut self, seq: i64, limit: Duration) -> Option<Value> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(index) = self
                .responses
                .iter()
                .position(|response| response["request_seq"] == seq)
            {
                return Some(self.responses.remove(index));
            }
            if !self.receive(Duration::from_millis(20)) || Instant::now() >= deadline {
                return None;
            }
        }
    }

    /// The next event `name`; earlier events of other names stay.
    fn event(&mut self, name: &str) -> Value {
        self.event_within(name, WAIT)
            .unwrap_or_else(|| panic!("no event {name:?}: {:?}", self.events))
    }

    fn event_within(&mut self, name: &str, limit: Duration) -> Option<Value> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(index) = self.events.iter().position(|event| event["event"] == name) {
                return self.events.remove(index);
            }
            if !self.receive(Duration::from_millis(50)) || Instant::now() >= deadline {
                return None;
            }
        }
    }

    /// Whether the adapter ended its side of the protocol within `limit`.
    fn closed(&mut self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while !self.ended && Instant::now() < deadline {
            self.receive(Duration::from_millis(50));
        }
        self.input.take();
        self.ended
    }
}

// ---------------------------------------------------------------------------------------------
// How the tests find atc.exe. This needs no GDB.

/// Only what cargo says about the program `atc` counts, and only if it says where it is.
#[test]
fn atc_is_found_in_the_messages_of_cargo() {
    let artifact = |name: &str, executable: Value| {
        json!({
            "reason": "compiler-artifact",
            "target": { "name": name },
            "executable": executable,
        })
        .to_string()
    };
    let before = [
        "a line that is not JSON".to_owned(),
        String::new(),
        artifact("build-script-build", Value::Null),
        artifact("other", json!(r"D:\some where\target\debug\other.exe")),
        json!({ "reason": "build-script-executed", "out_dir": r"D:\atc" }).to_string(),
    ];
    let after = [json!({ "reason": "build-finished", "success": true }).to_string()];
    let messages = |atc: &[String]| [&before[..], atc, &after[..]].concat().join("\n");

    let path = r"D:\some where\target\debug\atc.exe";
    assert_eq!(
        atc_in(&messages(&[artifact("atc", json!(path))])),
        Some(PathBuf::from(path))
    );
    assert_eq!(atc_in(&messages(&[artifact("atc", Value::Null)])), None);
    assert_eq!(atc_in(&messages(&[])), None);
    assert_eq!(atc_in(""), None);
}

// ---------------------------------------------------------------------------------------------
// Paths that the tools cannot use are refused before anything is made. These need no GDB.

/// A contest outside ASCII or with a path that is too long is refused by `start_with` before the
/// state directory, the session, or anything else exists (DBG1_WINDOWS_SPEC.md 7.1, 7.2).
#[test]
fn a_contest_that_the_tools_cannot_use_is_refused_before_anything_is_made() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("state");
    for directory in [
        temp.path().join("日本語"),
        temp.path().join("d".repeat(200)).join("e".repeat(60)),
    ] {
        std::fs::create_dir_all(&directory).unwrap();
        let contest = make_contest(&directory);
        let handle = start_with(
            start_request(&contest, "plain"),
            AdapterKind::Gdb,
            base.clone(),
            STATE,
            None,
        )
        .unwrap();
        let error = published(&handle).unwrap_err();
        let message = error.to_string();
        assert!(
            matches!(error, DebuggerError::Target(_)) && message.contains("contest directory"),
            "{message}"
        );
        assert!(!base.exists(), "something was made: {message}");
    }
}

/// A state directory that the tools cannot use keeps every session from being made in it.
#[test]
fn a_state_directory_that_the_tools_cannot_use_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let fitting = Store::open_at(&temp.path().join("state"), STATE).unwrap();
    check_store_for_tools(&fitting).unwrap();
    let store = Store::open_at(&temp.path().join("状態"), STATE).unwrap();
    let error = check_store_for_tools(&store).unwrap_err();
    assert!(matches!(error, DebuggerError::Unsupported(_)), "{error:?}");
    assert!(error.to_string().contains("ASCII"), "{error}");
    assert!(store.sessions.names().unwrap().is_empty());
    let room = tool_path::LONGEST - fitting.sessions.path().to_str().unwrap().len();
    let deep = temp.path().join("x".repeat(room.saturating_sub(40).max(1)));
    std::fs::create_dir_all(&deep).unwrap();
    if let Ok(store) = Store::open_at(&deep, STATE) {
        let error = check_store_for_tools(&store).unwrap_err();
        assert!(error.to_string().contains("characters long"), "{error}");
    }
}

// ---------------------------------------------------------------------------------------------
// The ordinary ways.

/// A run with a breakpoint: the program gets its sample, stops where the user asked, shows its
/// locals and the containers of the standard library, steps, and runs to its end. Its two streams
/// stay apart, the hook leaves nothing in its environment, and the session is removed once its
/// job is proved to be empty.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_run_stops_steps_shows_values_and_ends() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("plain");
    session.claim();
    let mut adapter = session.adapter();
    // GDB loads the program only once the configuration is done, so the breakpoint was pending.
    session.launch(&mut adapter, &[line_of("BREAK")]);

    let stopped = adapter.stopped_at(line_of("BREAK"));
    assert_eq!(stopped["body"]["reason"], "breakpoint", "{stopped}");
    let thread = stopped["body"]["threadId"].as_i64().unwrap();
    let frame = adapter.top_frame(thread);
    assert_eq!(
        Path::new(frame["source"]["path"].as_str().unwrap()),
        machine.tool_contest().join("A.cpp")
    );
    let scopes = adapter
        .dap
        .request("scopes", json!({"frameId": frame["id"]}));
    let locals = scopes["body"]["scopes"][0]["variablesReference"]
        .as_i64()
        .unwrap();
    let variables = adapter.variables(locals);
    let named = |name: &str| {
        variables
            .iter()
            .find(|variable| variable["name"] == name)
            .unwrap_or_else(|| panic!("no {name} in {variables:?}"))
            .clone()
    };
    assert!(
        named("command")["value"]
            .as_str()
            .unwrap()
            .contains("plain")
    );
    // GDB's adapter shows a map as its keys and values in turn; every element is there (the printer
    // of std::unordered_map would show half of them without the hook).
    for (name, expected) in [
        ("numbers", &["1", "2", "3"][..]),
        ("named", &["\"a\"", "1", "\"b\"", "2"]),
        ("unique", &["5", "6"]),
        ("table", &["1", "10", "2", "20", "3", "30"]),
    ] {
        let reference = named(name)["variablesReference"].as_i64().unwrap();
        let children = adapter.variables(reference);
        let mut values = children
            .iter()
            .map(|child| child["value"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let mut expected = expected
            .iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>();
        // The order of an unordered map is not fixed.
        values.sort();
        expected.sort();
        assert_eq!(values, expected, "{name}: {children:?}");
    }

    adapter.dap.request("next", json!({"threadId": thread}));
    let stepped = adapter.dap.event("stopped");
    assert_eq!(stepped["body"]["reason"], "step", "{stepped}");
    adapter.set_breakpoints(&machine.tool_contest(), &[]);
    adapter.proceed(thread);
    assert_eq!(session.run_to_end(&mut adapter), 0);

    let completion = session.completion();
    assert_eq!(completion.kind, EndKind::Finished);
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert_eq!(session.output(1, Stream::Stdout), "out plain 6\n");
    assert_eq!(
        session.output(1, Stream::Stderr),
        "constructor\nerr plain\n"
    );
    assert!(session.events.contains(&Event::Exited {
        generation: ExecutionGeneration(1),
        exit_code: 0
    }));
    assert!(machine.reached_main());
    session.assert_removed();
    // What was debugged stays known after the end, and the source is compared with that.
    let case = session.handle().case().unwrap();
    assert_eq!(
        (case.input.as_str(), case.expected.as_str()),
        ("plain\n", "")
    );
    let content = || read_source(case.source.clone()).recv_timeout(WAIT).unwrap();
    let built = SourceContent::Sha256(case.source_sha256.clone());
    assert_eq!(content(), built);
    std::fs::write(machine.contest.join("A.cpp"), "int main() {}\n").unwrap();
    let changed = content();
    assert!(matches!(changed, SourceContent::Sha256(_)) && changed != built);
    eprintln!("notes: {:?}", session.notes);
}

/// The user's breakpoints in a constructor, which runs before `main`, and on the first line of
/// `main`, where the hook checks the program, both stop. A stop of 16 s in the constructor, longer
/// than any limit of the start, lets the program go on all the same.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_breakpoints_before_and_at_main_stop_and_a_long_stop_before_main_passes() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("plain");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[line_of("CONSTRUCTOR"), line_of("MAIN")]);
    let stopped = adapter.stopped_at(line_of("CONSTRUCTOR"));
    let thread = stopped["body"]["threadId"].as_i64().unwrap();
    std::thread::sleep(Duration::from_secs(16));
    adapter.proceed(thread);
    // GDB puts a breakpoint on the line of `int main() {` after the prologue, at the first statement:
    // where the hook checks the program too.
    let stopped = adapter.stopped_at(line_of("MAIN") + 1);
    assert_eq!(stopped["body"]["reason"], "breakpoint", "{stopped}");
    assert_eq!(adapter.top_frame(thread)["name"], "main");
    assert!(!machine.reached_main());
    adapter.proceed(thread);
    assert_eq!(session.run_to_end(&mut adapter), 0);
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert_eq!(session.output(1, Stream::Stdout), "out plain 6\n");
    session.assert_removed();
}

/// A Restart is a new adapter with a run of its own: its output is apart from the run before, it
/// gets the same input and program without a new build, and the exit code shown is that of the
/// last run (7), not the one of the run that the Restart ended.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_restart_runs_the_same_input_and_program_and_keeps_the_output_apart() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("exit7");
    session.claim();
    let program = session.files().program.file(PROGRAM);
    let digest = |path: &Path| std::fs::read(path).unwrap();
    let built = digest(&program);
    let modified = std::fs::metadata(&program).unwrap().modified().unwrap();
    let mut first = session.adapter();
    session.launch(&mut first, &[line_of("BREAK")]);
    first.stopped_at(line_of("BREAK"));
    session.restart(&mut first);
    assert_eq!(session.output(1, Stream::Stdout), "");
    assert_eq!(session.output(1, Stream::Stderr), "constructor\n");

    let mut second = session.adapter();
    session.launch(&mut second, &[line_of("BREAK")]);
    let stopped = second.stopped_at(line_of("BREAK"));
    // The same program and input, and nothing built again.
    assert_eq!(digest(&program), built);
    assert_eq!(
        std::fs::metadata(&program).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(session.files().program.names().unwrap(), [PROGRAM]);
    assert_eq!(
        std::fs::read(session.files().root.file(SessionDir::INPUT)).unwrap(),
        b"exit7\n"
    );
    second.set_breakpoints(&machine.tool_contest(), &[]);
    second.proceed(stopped["body"]["threadId"].as_i64().unwrap());
    assert_eq!(session.run_to_end(&mut second), 7);
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.kind, EndKind::RuntimeError { exit_code: 7 });
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert_eq!(session.output(2, Stream::Stdout), "out exit7 6\n");
    assert_eq!(
        session.output(2, Stream::Stderr),
        "constructor\nerr exit7\n"
    );
    let exits = session
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Exited {
                generation,
                exit_code,
            } => Some((generation.0, *exit_code)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(exits, [(2, 7)]);
    session.assert_removed();
}

/// F-3 of DBG1-WF: the editor ends the adapter with `terminate` (as for a Stop, and for a Restart,
/// which is the same request to GDB) while the program runs, soon after atc let it run. Like VS
/// Code, the test asks for the threads right after `configurationDone`: GDB 17.2 can leave that
/// request, and every later one, waiting until the program stops. Every `terminate` is answered
/// all the same, at the latest once the owner ended the program of the adapter that the editor ends
/// (`DISMISSED_PROGRAM_LIMIT`). `ATC_TEST_GDB_ROUNDS` sets the rounds (10).
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_terminate_soon_after_the_run_started_is_answered() {
    let _quiet = quiet();
    let rounds = std::env::var("ATC_TEST_GDB_ROUNDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10);
    let machine = Machine::new();
    let mut unanswered = Vec::new();
    for round in 0..rounds {
        let mut session = machine.start("loop");
        session.claim();
        let mut adapter = session.adapter();
        adapter.dap.request(
            "initialize",
            json!({"clientID": "atc-test", "adapterID": "atc", "linesStartAt1": true,
                   "columnsStartAt1": true, "pathFormat": "path"}),
        );
        adapter.dap.event("initialized");
        let launch = adapter.dap.send(
            "launch",
            json!({"program": session.program(), "args": session.redirections(),
                   "cwd": machine.tool_contest()}),
        );
        let done = adapter.dap.send("configurationDone", json!({}));
        adapter.dap.send("threads", json!({}));
        assert_eq!(adapter.dap.response(done)["success"], true);
        assert_eq!(adapter.dap.response(launch)["success"], true);
        let deadline = Instant::now() + WAIT;
        loop {
            match session.handle().next_event(Duration::from_millis(5)) {
                Some(event @ Event::Started { .. }) => {
                    session.events.push(event);
                    break;
                }
                Some(event) => session.events.push(event),
                None => assert!(Instant::now() < deadline, "the run did not start"),
            }
        }
        std::thread::sleep(Duration::from_millis(20 * (round % 8)));
        session.notice(adapter.start, EditorEvent::Disconnecting);
        let sent = Instant::now();
        let seq = adapter.dap.send("terminate", json!({}));
        let answer = adapter.dap.response_within(seq, Duration::from_secs(10));
        eprintln!(
            "round {round}: terminate {} after {:?}",
            if answer.is_some() {
                "answered"
            } else {
                "NOT answered"
            },
            sent.elapsed()
        );
        if answer.is_some() && sent.elapsed() > Duration::from_secs(1) {
            eprintln!("round {round}: answered once the owner ended the program");
        }
        if answer.is_none() {
            unanswered.push(round);
            // What VS Code does next: it ends the host, and with it GDB and the program.
            session.end();
        } else {
            let _ = adapter.dap.event_within("terminated", WAIT);
            adapter.dap.send("disconnect", json!({"restart": false}));
        }
        adapter.wait_end();
        session.ended(adapter.start);
        let completion = session.completion();
        assert_eq!(completion.reclaim, Reclaim::Reclaimed, "{completion:?}");
    }
    assert!(
        unanswered.is_empty(),
        "rounds without an answer: {unanswered:?}"
    );
}

/// atc ends a session whose program runs: the editor is asked, stops it, and the job is proved
/// to be empty.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_atc_ends_a_session_whose_program_runs() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("loop");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[]);
    session.wait_for_output(1, Stream::Stdout, "out loop 6\n");
    session.end();
    until("the request to stop", WAIT, || {
        session.stop_was_asked().then_some(())
    });
    session.stop(&mut adapter);
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Requested, "{completion:?}");
    assert_eq!(completion.kind, EndKind::EndedByCaller);
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    session.assert_removed();
}

/// `abort()` stops in GDB and ends with 0xC0000409 when the user goes on; a write to NULL stops,
/// and the Stop button ends it. Both are reclaimed.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_an_abort_and_an_access_violation_stop_and_end() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("abort");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[]);
    let stopped = adapter.dap.event("stopped");
    let thread = stopped["body"]["threadId"].as_i64().unwrap();
    eprintln!("abort stopped: {}", stopped["body"]);
    adapter.proceed(thread);
    let code = session.run_to_end(&mut adapter);
    assert_eq!(code, i64::from(0xC000_0409_u32 as i32), "{code:#x}");
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.kind, EndKind::RuntimeError { exit_code: code });
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    drop(session);

    let mut session = machine.start("segv");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[]);
    let stopped = adapter.dap.event("stopped");
    eprintln!("access violation stopped: {}", stopped["body"]);
    session.stop(&mut adapter);
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.kind, EndKind::StoppedInEditor);
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    session.assert_removed();
}

/// A program that crashed and is continued to its end is no program that ended with 0, although GDB
/// says so: atc tells the code that Windows recorded. The code 1, which atc also gives what it ends
/// itself, is that of the program when GDB tells it.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_crash_that_is_continued_to_its_end_is_a_runtime_error() {
    let _quiet = quiet();
    let machine = Machine::new();
    for (command, crashes, code) in [
        ("segv", true, 0xC000_0005_u32),
        ("divide", true, 0xC000_0094),
        ("recurse", true, 0xC000_00FD),
        ("exit1", false, 1),
    ] {
        let mut session = machine.start(command);
        session.claim();
        let mut adapter = session.adapter();
        session.launch(&mut adapter, &[]);
        if crashes {
            session.continue_a_crash(&mut adapter);
        }
        let exit_code = i64::from(code.cast_signed());
        let told_by_gdb = session.run_to_end(&mut adapter);
        assert_eq!(
            told_by_gdb,
            if crashes { 0 } else { exit_code },
            "{command}"
        );
        let expected = Completion {
            reason: EndReason::Finished,
            kind: EndKind::RuntimeError { exit_code },
            reclaim: Reclaim::Reclaimed,
        };
        assert_eq!(session.completion(), expected, "{command}");
        let exited = Event::Exited {
            generation: ExecutionGeneration(1),
            exit_code,
        };
        assert_eq!(session.ends(), [exited], "{command}");
        session.assert_removed();
    }
}

/// atc may be done with a session before the editor says that its debug session is over. These tests
/// must not take that for a failure, but only for this last notice.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_last_notice_may_come_after_the_session_was_removed() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("plain");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[]);
    session.exited(&mut adapter, true);
    adapter.dap.event("terminated");
    session.notice(adapter.start, EditorEvent::Disconnecting);
    adapter.dap.send("disconnect", json!({"restart": false}));
    adapter.wait_end();
    let expected = Completion {
        reason: EndReason::Finished,
        kind: EndKind::Finished,
        reclaim: Reclaim::Reclaimed,
    };
    assert_eq!(session.completion(), expected);
    session.assert_removed();

    session.ended(adapter.start);
    let other = session.tell(adapter.start, EditorEvent::Disconnecting, false);
    assert_eq!(other.unwrap_err().kind(), io::ErrorKind::NotFound);
    session.assert_removed();
}

/// The first run crashes and is continued to its end, the user restarts it, and the second one ends
/// as it should: each has its own exit code, and the session ended with the second one.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_crash_before_a_restart_is_not_the_end_of_the_next_run() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("once");
    session.claim();
    let mut first = session.adapter();
    session.launch(&mut first, &[]);
    session.continue_a_crash(&mut first);
    assert_eq!(session.exited(&mut first, true), 0);
    first.dap.event("terminated");
    session.notice(first.start, EditorEvent::RestartRequested { restarts: 0 });
    first.dap.send("disconnect", json!({"restart": true}));
    first.wait_end();

    let mut second = session.adapter();
    session.launch(&mut second, &[]);
    assert_eq!(session.run_to_end(&mut second), 0);
    let expected = Completion {
        reason: EndReason::Finished,
        kind: EndKind::Finished,
        reclaim: Reclaim::Reclaimed,
    };
    assert_eq!(session.completion(), expected);
    let exited = |generation, code: u32| Event::Exited {
        generation: ExecutionGeneration(generation),
        exit_code: i64::from(code.cast_signed()),
    };
    assert_eq!(session.ends(), [exited(1, 0xC000_0005), exited(2, 0)]);
    session.assert_removed();
}

/// `detach` in the Debug Console: GDB tells that the program ended with 0 and lets go of it, but it
/// runs on until the host of the adapter, or the owner, ends the job. Whichever of that atc sees
/// when it reads the notice, it is no ordinary end, and no error of the program either.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_program_that_the_user_detached_has_no_known_end() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("loop");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[line_of("BREAK")]);
    adapter.stopped_at(line_of("BREAK"));
    let name = numbered(1, "launched");
    let recorded = session.files().generations.read::<Launched>(&name);
    let program = Process::find(recorded.unwrap().unwrap().process)
        .unwrap()
        .unwrap();
    let detached = adapter.dap.request(
        "evaluate",
        json!({"expression": "detach", "context": "repl"}),
    );
    assert_eq!(detached["success"], true, "{detached}");
    assert_eq!(session.exited(&mut adapter, true), 0);
    adapter.dap.event("terminated");
    // It goes on without the debugger.
    session.wait_for_output(1, Stream::Stdout, "out loop 6\n");
    assert!(!program.has_ended().unwrap());
    session.disconnect(&mut adapter);
    let expected = Completion {
        reason: EndReason::Finished,
        kind: EndKind::Unidentified,
        reclaim: Reclaim::Reclaimed,
    };
    assert_eq!(session.completion(), expected);
    let unknown = Event::ExitUnknown {
        generation: ExecutionGeneration(1),
    };
    assert_eq!(session.ends(), [unknown]);
    assert!(program.has_ended().unwrap());
    session.assert_removed();
}

/// A program that starts a child, lets go of its handles, and ends: the child is in the job of the
/// adapter and ends with it, and the session is reclaimed.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_child_that_the_program_leaves_ends_with_the_job() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("spawn");
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[]);
    assert_eq!(session.run_to_end(&mut adapter), 0);
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::Finished, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    let output = session.output(1, Stream::Stdout);
    let child = output
        .lines()
        .find_map(|line| line.strip_prefix("child "))
        .unwrap_or_else(|| panic!("no child in {output:?}"))
        .parse::<i32>()
        .unwrap();
    let left = Process::with_number(child).unwrap();
    assert!(
        left.is_none_or(|process| process.has_ended().unwrap()),
        "the child {child} still runs"
    );
    session.assert_removed();
}
// ---------------------------------------------------------------------------------------------
// What goes wrong.

/// Ends `process` with `code`, as a crash would.
fn terminate(process: &Process, code: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};

    // `process` holds a handle, so its number names it.
    let pid = u32::try_from(process.id().pid).unwrap();
    // SAFETY: plain system calls on a handle that is closed here.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        assert!(!handle.is_null());
        assert_ne!(TerminateProcess(handle, code), 0);
        CloseHandle(handle);
    }
}

/// Suspends every thread of `process`, so that it answers nothing.
fn suspend(process: &Process) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, SuspendThread, THREAD_SUSPEND_RESUME};

    let pid = u32::try_from(process.id().pid).unwrap();
    let mut suspended = 0;
    // SAFETY: plain system calls on handles that are closed here, and a structure of the right size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = u32::try_from(size_of::<THREADENTRY32>()).unwrap();
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !thread.is_null() {
                    if SuspendThread(thread) != u32::MAX {
                        suspended += 1;
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    assert!(suspended > 0);
}

/// GDB that crashes, a host that is killed, and a GDB that answers nothing: each session ends with
/// its own reason, and every process of its job is proved to be gone (DBG1_WINDOWS_SPEC.md 2.1).
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_crash_of_gdb_or_its_host_and_a_hung_gdb_are_reclaimed() {
    let _quiet = quiet();
    let machine = Machine::new();
    let stopped = |session: &mut Session<'_>| {
        session.claim();
        let mut adapter = session.adapter();
        session.launch(&mut adapter, &[line_of("BREAK")]);
        adapter.stopped_at(line_of("BREAK"));
        adapter
    };

    // GDB crashes. The program, which it debugs, ends with it.
    let mut session = machine.start("plain");
    let mut adapter = stopped(&mut session);
    let gdb = session.gdb(1);
    terminate(&gdb, 0xC000_0005);
    adapter.wait_end();
    eprintln!("the host said: {:?}", adapter.host_errors());
    // The extension of DBG1-WE says nothing more about an adapter that failed than that its debug
    // session ended (DBG1_WINDOWS_SPEC.md 2.5).
    session.ended(adapter.start);
    let completion = session.completion();
    assert!(
        matches!(&completion.reason, EndReason::AdapterFailed(_)),
        "{completion:?}"
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    eprintln!("GDB crashed: {}", completion.reason);
    drop(session);

    // The editor closes its end of the protocol without a word, and GDB ends in order (0).
    let mut session = machine.start("plain");
    let mut adapter = stopped(&mut session);
    let gdb = session.gdb(1);
    adapter.dap.input.take();
    adapter.wait_end();
    let completion = session.completion();
    eprintln!("the protocol was closed: {}", completion.reason);
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(gdb.has_ended().unwrap());
    drop(session);

    // The host is killed: GDB is in the job of the owner, not in the one of the host.
    let mut session = machine.start("plain");
    let mut adapter = stopped(&mut session);
    let gdb = session.gdb(1);
    adapter.kill();
    let completion = session.completion();
    assert_eq!(completion.reason, EndReason::HostLost, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(gdb.has_ended().unwrap());
    drop(session);

    // GDB hangs: atc asks the editor, which waits for an answer that does not come, and ends the
    // session without it.
    let mut session = machine.start("plain");
    let mut adapter = stopped(&mut session);
    let gdb = session.gdb(1);
    suspend(&gdb);
    let asked = Instant::now();
    session.end();
    until("the request to stop", WAIT, || {
        session.stop_was_asked().then_some(())
    });
    session.notice(adapter.start, EditorEvent::Disconnecting);
    adapter.dap.send("terminate", json!({}));
    let completion = session.completion();
    eprintln!(
        "hung GDB: {} after {:?}",
        completion.reason,
        asked.elapsed()
    );
    assert_eq!(completion.reason, EndReason::Requested, "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(gdb.has_ended().unwrap());
    adapter.wait_end();
    session.assert_removed();
}

/// GDB stops every redirection when it cannot open one of them, and closes those that it opened
/// (DBG1_WINDOWS_SPEC.md 5.2, item 2). The owner never sees both streams connected, so it refuses the
/// run, and the program never gets past the start of main.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_redirection_that_fails_keeps_the_program_from_main() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("plain");
    session.claim();
    let mut adapter = session.adapter();
    let missing = format!(
        r#"< "{}" > {} 2> {}-missing"#,
        session.tool_directory().join(SessionDir::INPUT).display(),
        pipe_name(&session.id, Stream::Stdout),
        pipe_name(&session.id, Stream::Stderr)
    );
    session.launch_with(&mut adapter, &missing, &[]);
    let (launched, failed) = session.observe_launch(WAIT);
    eprintln!("redirection failed: launched {launched}, hook: {failed:?}");
    session.stop_when_asked(&mut adapter);
    let completion = session.completion();
    eprintln!("redirection failed: {}", completion.reason);
    assert!(
        matches!(&completion.reason, EndReason::LaunchFailed(_)),
        "{completion:?}"
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(!machine.reached_main());
    assert!(failed.is_some());
    session.assert_removed();
}

/// Another process opens the output stream of a run before GDB does. Each pipe takes one writer, so
/// GDB cannot open it. Measured here: whether GDB makes the program at all, and what the owner and the
/// hook do. Whatever GDB does, the program does not get past the start of main.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_stream_that_another_process_opened_first_keeps_the_program_from_main() {
    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("plain");
    session.claim();
    let mut adapter = session.adapter();
    adapter.dap.request(
        "initialize",
        json!({"clientID": "atc-test", "adapterID": "atc", "pathFormat": "path"}),
    );
    adapter.dap.event("initialized");
    // GDB runs, so the owner has made the pipes of its run.
    let first = until("the output stream", WAIT, || {
        OpenOptions::new()
            .write(true)
            .open(pipe_name(&session.id, Stream::Stdout))
            .ok()
    });
    let launch = adapter.dap.send(
        "launch",
        json!({"program": session.program(), "args": session.redirections(),
               "cwd": machine.tool_contest()}),
    );
    adapter.dap.request("configurationDone", json!({}));
    let answer = adapter.dap.response(launch);
    let (launched, failed) = session.observe_launch(WAIT);
    eprintln!(
        "another process first: launch answer {}, launched {launched}, hook: {failed:?}",
        answer["success"]
    );
    session.stop_when_asked(&mut adapter);
    let completion = session.completion();
    eprintln!("another process first: {}", completion.reason);
    assert!(completion.reason.is_failure(), "{completion:?}");
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(!machine.reached_main());
    drop(first);
    session.assert_removed();
}

const HELPER_BASE: &str = "ATC_TEST_GDB_BASE";
const HELPER_CONTEST: &str = "ATC_TEST_GDB_CONTEST";

/// The owner of a session with GDB in another process, so that it can be ended. It says when the
/// session was made, and ends it when its standard input ends. Does nothing when run by itself.
#[test]
#[ignore = "launched as a child process by gdb tests"]
fn owner_helper_with_gdb() {
    let (Some(base), Some(contest)) = (
        std::env::var_os(HELPER_BASE),
        std::env::var_os(HELPER_CONTEST),
    ) else {
        return;
    };
    let handle = start_with(
        start_request(Path::new(&contest), "plain"),
        AdapterKind::Gdb,
        PathBuf::from(&base),
        STATE,
        None,
    )
    .unwrap();
    published(&handle).unwrap();
    println!("session started");
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    drop(handle);
}

/// The owner is killed while the program is stopped: the host ends GDB and the program and proves
/// it, and a later atc takes that proof and removes the session.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_end_of_the_owner_ends_the_run_and_a_later_atc_removes_it() {
    let _quiet = quiet();
    let machine = Machine::new();
    let (_, module) = module_path!().split_once("::").unwrap();
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::owner_helper_with_gdb")])
        .args(["--ignored", "--nocapture"])
        .env(HELPER_BASE, &machine.base)
        .env(HELPER_CONTEST, &machine.contest)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = lines(owner.stdout.take().unwrap());
    until("the session", WAIT, || {
        output
            .try_iter()
            .any(|line| line.contains("session started"))
            .then_some(())
    });
    let id = machine
        .store()
        .requests
        .names()
        .unwrap()
        .iter()
        .find_map(|name| name.strip_suffix(".json")?.parse::<SessionId>().ok())
        .unwrap();
    let mut session = machine.session(id);
    session.claim();
    let mut adapter = session.adapter();
    session.launch(&mut adapter, &[line_of("BREAK")]);
    adapter.stopped_at(line_of("BREAK"));
    let gdb = session.gdb(1);
    let recorded = session
        .files()
        .generations
        .read::<Launched>(&numbered(1, "launched"))
        .unwrap()
        .unwrap();
    let program = Process::find(recorded.process).unwrap().unwrap();

    owner.kill().unwrap();
    owner.wait().unwrap();
    adapter.wait_end();
    assert!(gdb.has_ended().unwrap() && program.has_ended().unwrap());
    let store = machine.store();
    let lock = lock_store(&store, &|| false).unwrap();
    let survey = sweep(&store).unwrap();
    drop(lock);
    assert!(
        survey.obstacle.is_none(),
        "{:?}",
        survey.obstacle.map(|o| o.reason)
    );
    assert!(store.sessions.names().unwrap().is_empty());
}
// ---------------------------------------------------------------------------------------------
// The hook alone: GDB, the hook of the product, and the program, with this test as the owner, which
// answers in one way or another, or not at all.

/// A source file and the lines of its breakpoints.
type Breakpoints = (PathBuf, Vec<u32>);

/// What an editor asks for to have the breakpoints of a file.
fn breakpoints((path, lines): &Breakpoints) -> Value {
    let lines: Vec<_> = lines.iter().map(|line| json!({"line": line})).collect();
    json!({"source": {"path": path}, "breakpoints": lines})
}

/// The job of a test that starts GDB itself. GDB is in it, and so is all that GDB starts.
///
/// This process has the only handle to it. So whatever is in it ends with this value, also after a
/// failure of the test, and if the test program itself is ended, the system does it.
struct TestJob(Job);

impl TestJob {
    fn new() -> Self {
        let name = job_name(&SessionId::random().unwrap(), AdapterInstanceId(1));
        Self(Job::create(&name).unwrap())
    }

    /// Takes a program that this test has just started. If it cannot, it ends the program, which it
    /// still holds, and fails, unless the program has ended by itself.
    fn take(&self, child: &mut Child) {
        let Err(error) = try_assign(&self.0, child) else {
            return;
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("the program cannot be put into the job of the test: {error}");
    }

    fn contains(&self, process: &Process) -> bool {
        self.0.contains(process).unwrap()
    }
}

impl Drop for TestJob {
    fn drop(&mut self) {
        let ending = self.0.end(&|| Ok(true), END_LIMIT);
        if ending == Ending::Confirmed {
            return;
        }
        let told = format!("what this test started may still run: {ending:?}");
        if std::thread::panicking() {
            // Another panic would end the test program, and nobody would hear of the first one.
            eprintln!("{told}");
        } else {
            panic!("{told}");
        }
    }
}

/// A session as far as the hook sees it, and a program built for debugging.
struct Bare {
    /// The first field: whatever runs in the temporary directory ends before that is removed.
    job: TestJob,
    /// The temporary directory in the form for tools.
    root: PathBuf,
    directory: PathBuf,
    id: SessionId,
    nonce: Nonce,
    owner: Option<FileLock>,
    gdb: PathBuf,
    /// The last field: the lock in it is released first, so that it can be removed.
    temp: tempfile::TempDir,
}

impl Bare {
    fn new() -> Self {
        Self::of(SOURCE)
    }

    fn of(source: impl AsRef<[u8]>) -> Self {
        Self::of_parts(source, &[])
    }

    /// As `of`. With `parts`, the source is compiled once with each of these options, and all of them
    /// together are the program.
    fn of_parts(source: impl AsRef<[u8]>, parts: &[&str]) -> Self {
        let temp = tempfile::Builder::new()
            .prefix("atc hook ")
            .tempdir()
            .unwrap();
        let root = tool_path::of_existing(temp.path()).unwrap().unwrap();
        let directory = root.join("session");
        std::fs::create_dir_all(directory.join("gen")).unwrap();
        let owner = FileLock::create(&directory.join("owner.lock")).unwrap();
        std::fs::write(root.join("A.cpp"), source).unwrap();
        std::fs::write(root.join("in.txt"), "plain\n").unwrap();
        let compile = |arguments: &[&str]| {
            let compiled = Command::new("g++")
                .args(["-g", "-O0"])
                .args(arguments)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(compiled.status.success(), "{compiled:?}");
        };
        let objects: Vec<_> = (0..parts.len()).map(|at| format!("{at}.o")).collect();
        for (part, object) in parts.iter().zip(&objects) {
            compile(&["-c", part, "A.cpp", "-o", object]);
        }
        let mut arguments: Vec<_> = objects.iter().map(String::as_str).collect();
        if parts.is_empty() {
            arguments.push("A.cpp");
        }
        arguments.extend(["-o", PROGRAM]);
        compile(&arguments);
        let gdb = adapter::check_environment(AdapterKind::Gdb, "g++", &|| false)
            .unwrap()
            .program;
        Self {
            job: TestJob::new(),
            temp,
            root,
            directory,
            id: SessionId::random().unwrap(),
            nonce: Nonce::random().unwrap(),
            owner: Some(owner),
            gdb,
        }
    }

    /// What the host gives GDB.
    fn environment(&self) -> Vec<(OsString, OsString)> {
        let bin = self.gdb.parent().unwrap();
        let mut environment = vec![("PATH".into(), adapter::gdb_path_with(bin).unwrap())];
        environment.extend(adapter::gdb_hook_environment(
            &self.id,
            &self.directory,
            AdapterInstanceId(1),
            ExecutionGeneration(1),
            &self.nonce,
        ));
        environment
    }

    /// GDB with `hook`, started as the host starts it.
    fn gdb(&self, hook: &str, environment: &[(OsString, OsString)]) -> (Child, Dap) {
        let file = self.root.join("hook.py");
        std::fs::write(&file, hook).unwrap();
        self.gdb_with(&file, environment)
    }

    /// GDB with whatever has the path `file`, started as the host starts it, but put into the job only
    /// afterwards. If this process is ended in between, GDB ends by itself, since its standard input
    /// does. It has no program by then: that is started only when the editor asks for it.
    fn gdb_with(&self, file: &Path, environment: &[(OsString, OsString)]) -> (Child, Dap) {
        let mut child = self.start(file, environment);
        let dap = Dap::new(child.stdin.take().unwrap(), child.stdout.take().unwrap());
        (child, dap)
    }

    fn start(&self, file: &Path, environment: &[(OsString, OsString)]) -> Child {
        let mut child = Command::new(&self.gdb)
            .args(adapter::gdb_arguments(file))
            .env_remove("PATH")
            .envs(environment.iter().map(|(name, value)| (name, value)))
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.job.take(&mut child);
        child
    }

    /// Starts the program, with its streams in files of the temporary directory.
    fn launch(&self, dap: &mut Dap) {
        let (launch, done) = self.begin(dap);
        dap.response(done);
        let launched = dap.response(launch);
        assert_eq!(launched["success"], true, "{launched}");
    }

    /// Asks for the start of the program without waiting for the answers: the numbers of `launch`
    /// and of `configurationDone`.
    fn begin(&self, dap: &mut Dap) -> (i64, i64) {
        let client = json!({"clientID": "atc-test", "adapterID": "atc", "pathFormat": "path"});
        self.begin_as(dap, client, &[])
    }

    /// As `begin`, for an editor that says of itself what `client` has, with breakpoints at the lines
    /// of each file. It asks for those of the next file without waiting, as VS Code does.
    fn begin_as(&self, dap: &mut Dap, client: Value, files: &[Breakpoints]) -> (i64, i64) {
        dap.request("initialize", client);
        dap.event("initialized");
        let launch = dap.send(
            "launch",
            json!({"program": self.root.join(PROGRAM), "args": "< in.txt > out.txt 2> err.txt",
                   "cwd": self.root}),
        );
        let asked: Vec<_> = files
            .iter()
            .map(|file| dap.send("setBreakpoints", breakpoints(file)))
            .collect();
        for request in asked {
            let set = dap.response(request);
            assert_eq!(set["success"], true, "{set}");
        }
        (launch, dap.send("configurationDone", json!({})))
    }

    fn record<T: serde::de::DeserializeOwned>(&self, kind: &str) -> Option<T> {
        let path = self.directory.join("gen").join(numbered(1, kind));
        let bytes = std::fs::read(path).ok()?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }

    fn launched(&self) -> Launched {
        until("the record of the program", WAIT, || {
            self.record("launched")
        })
    }

    /// Answers as the owner does: complete, under a name that nothing has.
    fn go(&self, nonce: &Nonce, proceed: bool, message: &str) {
        let generations = self.directory.join("gen");
        let temporary = generations.join(".go.tmp");
        let go = Go {
            nonce: nonce.clone(),
            proceed,
            message: message.into(),
        };
        std::fs::write(&temporary, serde_json::to_vec(&go).unwrap()).unwrap();
        std::fs::rename(&temporary, generations.join(numbered(1, "go"))).unwrap();
    }

    fn reached_main(&self) -> bool {
        self.root.join(MARK).exists()
    }

    fn file(&self, name: &str) -> String {
        text(&std::fs::read(self.root.join(name)).unwrap_or_default())
    }
}

/// The hook records the program as soon as it exists, by the number and start time that atc finds
/// it with, keeps it at the start of main until the owner lets it go, and leaves nothing of itself in
/// the environment of the program.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_hook_records_the_program_as_atc_finds_it_and_waits_for_go() {
    let _quiet = quiet();
    let bare = Bare::new();
    let (mut gdb, mut dap) = bare.gdb(&adapter::gdb_launch_hook(), &bare.environment());
    bare.launch(&mut dap);
    let launched = bare.launched();
    assert_eq!(launched.nonce, bare.nonce);
    let program = Process::find(launched.process)
        .unwrap()
        .expect("atc finds the program by the record of the hook");
    std::thread::sleep(Duration::from_secs(1));
    assert!(!bare.reached_main());
    assert!(!program.has_ended().unwrap());
    bare.go(&bare.nonce, true, "");
    let exited = dap.event("exited");
    assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
    assert!(bare.reached_main());
    assert_eq!(bare.file("err.txt"), "constructor\nerr plain\n");
    assert!(bare.record::<Failed>("failed").is_none());
    let _ = gdb.kill();
    let _ = gdb.wait();
}

/// atc moves its answer to its name with a handle that may delete it. The hook reads the answer while
/// that handle is still open: Python's `open` did not share deleting, failed with a sharing violation,
/// and the hook ended the program, which stopped Restarts in a real VS Code (F-1 of DBG1-WF).
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_hook_reads_the_answer_while_its_move_still_holds_it() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let _quiet = quiet();
    let bare = Bare::new();
    let (mut gdb, mut dap) = bare.gdb(&adapter::gdb_launch_hook(), &bare.environment());
    bare.launch(&mut dap);
    bare.launched();
    // The answer gets its name with a handle that may delete it still open, as right after a move.
    let generations = bare.directory.join("gen");
    let temporary = generations.join(".go.tmp");
    let go = Go {
        nonce: bare.nonce.clone(),
        proceed: true,
        message: String::new(),
    };
    std::fs::write(&temporary, serde_json::to_vec(&go).unwrap()).unwrap();
    let held = std::fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .open(&temporary)
        .unwrap();
    std::fs::rename(&temporary, generations.join(numbered(1, "go"))).unwrap();
    let exited = dap.event("exited");
    assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
    assert!(bare.reached_main());
    assert!(
        bare.record::<Failed>("failed").is_none(),
        "the hook gave up"
    );
    drop(held);
    let _ = gdb.kill();
    let _ = gdb.wait();
}

/// Without the permission of the owner the program never gets past the start of main: the hook
/// records why, ends the program, and keeps it stopped, also when the user goes on.
///
/// **GDB 17.2 fails this now and then**, mostly on a busy PC, for a mistake of its own: it says that the
/// program goes on, and never says that the program has ended, although it has. While it steps past
/// the breakpoint at main, it only waits for news of one thread, and those of the end can come from
/// another one. It then waits for ever, and only the job of the test ends it (`TestJob`). That was
/// never seen with GDB 18.1.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_hook_keeps_the_program_before_main_without_a_permission() {
    let _quiet = quiet();
    for (case, expected) in [
        ("refused", "refused by the test"),
        ("another request", "belongs to another request"),
        ("owner gone", "atc has ended"),
        ("no answer", "did not answer in time"),
    ] {
        let mut bare = Bare::new();
        let (mut gdb, mut dap) = bare.gdb(&adapter::gdb_launch_hook(), &bare.environment());
        bare.launch(&mut dap);
        let launched = bare.launched();
        let program = Process::find(launched.process).unwrap().unwrap();
        match case {
            "refused" => bare.go(&bare.nonce, false, "refused by the test"),
            "another request" => bare.go(&Nonce::random().unwrap(), true, ""),
            "owner gone" => drop(bare.owner.take()),
            _ => {}
        }
        let failed = until("the reason", WAIT, || bare.record::<Failed>("failed"));
        assert!(failed.message.contains(expected), "{case}: {failed:?}");
        assert_eq!(failed.process, Some(launched.process), "{case}");
        let stopped = dap.event("stopped");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!bare.reached_main(), "{case}");
        // The user goes on. The program was told to end while GDB held it, and it ends as soon as
        // GDB lets it go, without running any further.
        let thread = stopped["body"]["threadId"].as_i64().unwrap();
        let continued = dap.request("continue", json!({"threadId": thread}));
        assert_eq!(continued["success"], true, "{case}: {continued}");
        let exited = dap.event("exited");
        eprintln!("{case}: {} ({})", failed.message, exited["body"]);
        assert!(
            program.wait(WAIT).unwrap(),
            "{case}: the program still runs"
        );
        assert!(!bare.reached_main(), "{case}");
        let _ = gdb.kill();
        let _ = gdb.wait();
    }
}

/// GDB that keeps a program at the start of main, which the test has refused, and that is suspended.
/// So neither of them ends by itself any more, as GDB otherwise does once its standard input ends.
struct Stuck {
    dap: Dap,
    _gdb: Child,
    bare: Bare,
    /// Both of them, GDB first.
    processes: [ProcessId; 2],
}

impl Stuck {
    fn new() -> Self {
        let bare = Bare::new();
        let (gdb, mut dap) = bare.gdb(&adapter::gdb_launch_hook(), &bare.environment());
        bare.launch(&mut dap);
        let program = Process::find(bare.launched().process).unwrap().unwrap();
        bare.go(&bare.nonce, false, "refused by the test");
        until("the reason", WAIT, || bare.record::<Failed>("failed"));
        dap.event("stopped");
        let debugger = Process::with_number(i32::try_from(gdb.id()).unwrap());
        let debugger = debugger.unwrap().unwrap();
        // Otherwise nothing would end them after the next step.
        assert!(bare.job.contains(&debugger) && bare.job.contains(&program));
        suspend(&debugger);
        Self {
            dap,
            _gdb: gdb,
            bare,
            processes: [debugger.id(), program.id()],
        }
    }

    /// Handles to both that stay when this is gone.
    fn hold(processes: [ProcessId; 2]) -> [Process; 2] {
        let held = processes.map(|id| Process::find(id).unwrap().unwrap());
        assert!(held.iter().all(|process| !process.has_ended().unwrap()));
        held
    }
}

/// However a test ends, GDB and its program end with it, also a GDB that hangs: after a check that
/// fails, an answer that does not come in time, and an error, and if the test program is ended.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_that_hangs_ends_with_its_test_however_that_ends() {
    let _quiet = quiet();
    // With what the failure says.
    type Case = (&'static str, &'static str, fn(&mut Stuck));
    let failures: [Case; 3] = [
        ("a check", "as told", |_| assert_eq!(1, 2, "as told")),
        ("no answer", "timed out waiting for the threads", |stuck| {
            let asked = stuck.dap.send("threads", json!({}));
            let answer = Duration::from_millis(10);
            until("the threads", Duration::from_millis(300), || {
                stuck.dap.response_within(asked, answer)
            });
        }),
        ("an error", "NotFound", |stuck| {
            std::fs::read(stuck.bare.root.join("nothing")).unwrap();
        }),
    ];
    for (case, wanted, fail) in failures {
        let mut held = None;
        let failed = catch_unwind(AssertUnwindSafe(|| {
            let mut stuck = Stuck::new();
            held = Some(Stuck::hold(stuck.processes));
            fail(&mut stuck);
        }));
        let reason = failed.expect_err(case);
        let reason = reason.downcast::<String>().unwrap();
        assert!(reason.contains(wanted), "{case}: {reason}");
        for process in held.unwrap() {
            assert!(process.has_ended().unwrap(), "{case}: {:?}", process.id());
        }
    }

    // The test program is ended: nothing of it runs any more that could clean up. This one is another
    // process, in a job around that of its test. So nothing would be left if its own did not work, but
    // that has to be seen first.
    let temp = tempfile::tempdir().unwrap();
    let around = TestJob::new();
    let mut command = Helper::command(module_path!(), "bare_helper_with_a_gdb_that_hangs");
    command
        .env(HELPER_BASE, temp.path())
        .env("TMP", temp.path())
        .env("TEMP", temp.path());
    let mut helper = Member::start(&around.0, &command);
    let processes = serde_json::from_str(&helper.expect("GDB hangs: ")).unwrap();
    let held = Stuck::hold(processes);
    assert!(held.iter().all(|process| around.contains(process)));
    assert!(!helper.process.has_ended().unwrap());
    terminate(&helper.process, 1);
    assert!(helper.process.wait(WAIT).unwrap());
    for process in &held {
        let has_ended = process.wait(END_LIMIT).unwrap();
        assert!(has_ended, "after the end of its test: {:?}", process.id());
    }
}

/// A test with a GDB that hangs, in a process that can be ended. Its temporary files are where the test
/// that started it says. Does nothing when run by itself.
#[test]
#[ignore = "launched as a child process by gdb tests"]
fn bare_helper_with_a_gdb_that_hangs() {
    if std::env::var_os(HELPER_BASE).is_none() {
        return;
    }
    let stuck = Stuck::new();
    let processes = serde_json::to_string(&stuck.processes).unwrap();
    println!("GDB hangs: {processes}");
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}

/// GDB with the hook ends by itself once nobody has the other ends of its streams, however far it has
/// come with its start. That is all that ends it if the test program is ended before GDB is in the
/// job of the test (`Bare::gdb_with`).
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_with_the_hook_ends_once_its_input_ends() {
    let _quiet = quiet();
    let bare = Bare::new();
    let hook = bare.root.join("hook.py");
    std::fs::write(&hook, adapter::gdb_launch_hook()).unwrap();
    for after in [0, 50, 300, 1000] {
        let mut gdb = bare.start(&hook, &bare.environment());
        std::thread::sleep(Duration::from_millis(after));
        assert!(gdb.try_wait().unwrap().is_none(), "it ended too early");
        drop((gdb.stdin.take(), gdb.stdout.take()));
        let began = Instant::now();
        let status = until("the end of GDB", WAIT, || gdb.try_wait().unwrap());
        eprintln!(
            "closed after {after} ms: {status}, {:?} later",
            began.elapsed()
        );
    }
}

/// What a test starts and cannot put into its job is ended, and nothing else is. The programs here
/// only wait.
#[test]
fn a_program_that_cannot_join_the_job_of_its_test_is_ended() {
    let _quiet = quiet();
    let start = |job: &TestJob| {
        let mut child = idle_program().spawn().unwrap();
        job.take(&mut child);
        let process = Process::with_number(i32::try_from(child.id()).unwrap());
        let process = process.unwrap().unwrap();
        assert!(job.contains(&process) && !process.has_ended().unwrap());
        (child, process)
    };
    let (one, other) = (TestJob::new(), TestJob::new());
    let (mut child, process) = start(&one);
    let (_kept, kept) = start(&other);
    // It is in a job already, and that has not everything that the other one has.
    let refused = catch_unwind(AssertUnwindSafe(|| other.take(&mut child)));
    let reason = refused.expect_err("a failure");
    let reason = reason.downcast::<String>().unwrap();
    assert!(reason.contains("cannot be put into the job"), "{reason}");
    assert!(process.has_ended().unwrap());
    assert!(!kept.has_ended().unwrap());
    drop((one, other));
    assert!(kept.has_ended().unwrap());

    // One that has ended by itself is no failure of the job. The test looks for its end anyway.
    let mut command = Command::new(system_program("cmd.exe"));
    let mut child = command.args(["/d", "/c", "exit 3"]).spawn().unwrap();
    let process = Process::with_number(i32::try_from(child.id()).unwrap());
    if let Some(process) = process.unwrap() {
        assert!(process.wait(WAIT).unwrap());
    }
    TestJob::new().take(&mut child);
    assert_eq!(child.wait().unwrap().code(), Some(3));
}

/// A hook that cannot be installed for any reason ends GDB with exit code 9 before it reads the
/// debug protocol, so the program is never made (DBG1_WINDOWS_SPEC.md 5.2, item 5). That includes a
/// hook that GDB cannot read at all, which GDB itself only warns about, and one that did everything
/// but leave its mark: the command after it ends GDB then (R-1 of DBG1_WD_REVIEW_R1.md).
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_hook_that_cannot_be_installed_ends_gdb_before_a_program_exists() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let _quiet = quiet();
    let bare = Bare::new();
    let mut without_nonce = bare.environment();
    without_nonce.retain(|(name, _)| name != "ATC_DEBUGGER_NONCE");
    let mut without_session = bare.environment();
    for (name, value) in &mut without_session {
        if name == "ATC_DEBUGGER_SESSION_DIR" {
            *value = bare.root.join("nowhere").into();
        }
    }
    let body = adapter::gdb_launch_hook_body();
    let mark = "setattr(gdb, MARK, session.nonce)";
    assert_eq!(body.matches(mark).count(), 1);
    let unmarked = adapter::gdb_launch_hook_with(&body.replace(mark, "pass"));
    // The mark of another request is no mark of this one.
    let other = adapter::gdb_launch_hook_with(&body.replace(mark, "setattr(gdb, MARK, 'f' * 32)"));
    let missing = bare.root.join("missing.py");
    let directory = bare.root.join("directory.py");
    std::fs::create_dir(&directory).unwrap();
    let locked = bare.root.join("locked.py");
    std::fs::write(&locked, adapter::gdb_launch_hook()).unwrap();
    for (case, hook, environment) in [
        (
            "not Python",
            Some(adapter::gdb_launch_hook_with("this is (not Python")),
            bare.environment(),
        ),
        (
            "raises",
            Some(adapter::gdb_launch_hook_with(
                "raise RuntimeError('the hook is broken')",
            )),
            bare.environment(),
        ),
        ("no nonce", Some(adapter::gdb_launch_hook()), without_nonce),
        (
            "no session",
            Some(adapter::gdb_launch_hook()),
            without_session,
        ),
        ("no mark", Some(unmarked), bare.environment()),
        (
            "the mark of another request",
            Some(other),
            bare.environment(),
        ),
        ("missing", None, bare.environment()),
        ("a directory", None, bare.environment()),
        ("cannot be read", None, bare.environment()),
    ] {
        // Nobody else may open it while GDB starts.
        let _held = (case == "cannot be read").then(|| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&locked)
                .unwrap()
        });
        let (mut gdb, mut dap) = match (case, hook) {
            (_, Some(hook)) => bare.gdb(&hook, &environment),
            ("missing", None) => bare.gdb_with(&missing, &environment),
            ("a directory", None) => bare.gdb_with(&directory, &environment),
            _ => bare.gdb_with(&locked, &environment),
        };
        // An editor would go on with the protocol; nothing takes it.
        dap.send(
            "initialize",
            json!({"clientID": "atc-test", "adapterID": "atc"}),
        );
        dap.send(
            "launch",
            json!({"program": bare.root.join(PROGRAM), "cwd": bare.root}),
        );
        dap.send("configurationDone", json!({}));
        let status = until("the end of GDB", WAIT, || gdb.try_wait().unwrap());
        assert_eq!(status.code(), Some(adapter::HOOK_FAILED), "{case}");
        // GDB never spoke the debug protocol.
        assert!(dap.closed(WAIT), "{case}");
        assert!(
            dap.responses.is_empty() && dap.events.is_empty(),
            "{case}: {:?} {:?}",
            dap.responses,
            dap.events
        );
        assert!(bare.record::<Launched>("launched").is_none(), "{case}");
        assert!(!bare.reached_main(), "{case}");
        eprintln!(
            "{case}: GDB ended with {status:?}, failed: {:?}",
            bare.record::<Failed>("failed")
        );
    }
}

/// A hook that must keep a program from running but can neither identify it nor have it ended ends
/// GDB, also when it cannot write why either (R-5 of DBG1_WD_REVIEW_R1.md). The faults are put into
/// the hook of the product, which runs as it is otherwise.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_hook_that_cannot_end_a_program_ends_gdb_also_without_a_record() {
    let _quiet = quiet();
    let body = adapter::gdb_launch_hook_body();
    let last = "\nLAUNCH = install()\n";
    assert!(body.ends_with(last));
    // No process can be opened (to identify it or to end it), or only none to end it. And no
    // record of the failure can be written.
    let faults = |refused: &str| {
        format!(
            "\nclass Refusing:\n    def __getattr__(self, name):\n        return getattr(REAL, name)\n\
             \n    def OpenProcess(self, access, inherit, pid):\n        \
             return None if access & ({refused}) else REAL.OpenProcess(access, inherit, pid)\n\
             \n\nREAL = KERNEL32\nKERNEL32 = Refusing()\nPUBLISH = Session.publish\n\
             \n\ndef publish(self, kind, **value):\n    if kind == 'failed':\n        \
             raise OSError('injected: the record cannot be written')\n    \
             return PUBLISH(self, kind, **value)\n\n\nSession.publish = publish\n"
        )
    };
    for (case, refused) in [
        // It fails when the program exists, before it was recorded.
        (
            "unidentified",
            "PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE",
        ),
        // It is recorded; the owner refuses it, and it cannot be ended.
        ("not ended", "PROCESS_TERMINATE"),
    ] {
        let bare = Bare::new();
        let hook = format!(
            "{}{}{last}",
            &body[..body.len() - last.len()],
            faults(refused)
        );
        let (mut gdb, mut dap) =
            bare.gdb(&adapter::gdb_launch_hook_with(&hook), &bare.environment());
        // GDB may end before it answers.
        bare.begin(&mut dap);
        let program = if case == "not ended" {
            let launched = bare.launched();
            let program = Process::find(launched.process).unwrap().unwrap();
            bare.go(&bare.nonce, false, "refused by the test");
            Some(program)
        } else {
            None
        };
        let status = until("the end of GDB", WAIT, || gdb.try_wait().unwrap());
        assert_eq!(status.code(), Some(adapter::HOOK_FAILED), "{case}");
        assert!(bare.record::<Failed>("failed").is_none(), "{case}");
        assert_eq!(
            bare.record::<Launched>("launched").is_some(),
            case == "not ended",
            "{case}"
        );
        // The system ends the program with its debugger. In a session nothing depends on that: atc's
        // job of the adapter proves the end. Here it is only looked at, and the job of the test ends
        // nothing before `bare` is gone. A program that went on would have reached main.
        if let Some(program) = program {
            let ended = program.wait(WAIT).unwrap();
            if !ended {
                terminate(&program, 1);
            }
            assert!(ended, "{case}: the program still runs");
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(!bare.reached_main(), "{case}");
        assert!(dap.closed(WAIT), "{case}");
        eprintln!("{case}: GDB ended with {status:?}");
    }
}

/// The hook checks the program that it recorded. Another program that the same GDB starts, for
/// example with `run` in the debug console, is not let past main.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_the_hook_lets_no_other_program_of_the_same_gdb_past_main() {
    let _quiet = quiet();
    let bare = Bare::new();
    let (mut gdb, mut dap) = bare.gdb(&adapter::gdb_launch_hook(), &bare.environment());
    bare.launch(&mut dap);
    let first = bare.launched();
    bare.go(&bare.nonce, true, "");
    dap.event("exited");
    std::fs::remove_file(bare.root.join(MARK)).unwrap();
    let ran = dap.request("evaluate", json!({"expression": "run", "context": "repl"}));
    eprintln!("run again: {}", ran["success"]);
    let failed = until("the reason", WAIT, || bare.record::<Failed>("failed"));
    assert!(failed.message.contains("did not check"), "{failed:?}");
    assert_ne!(failed.process, Some(first.process));
    assert!(!bare.reached_main());
    let _ = gdb.kill();
    let _ = gdb.wait();
}
// ---------------------------------------------------------------------------------------------
// The printers of the hook: what the editor gets of the containers of a program, and how soon.

/// The program. Its input names the function to run; the marks name lines for breakpoints.
const CONTAINERS: &str = r#"#include <bits/stdc++.h>
using namespace std;

// Memory full of pointers to itself. Whoever follows them comes to no end.
uintptr_t ring[128];

// Memory that holds `words`, taken for a T whose constructor did not run. Each `id` has its own.
template <class T, int id = 0> T &unconstructed(initializer_list<uintptr_t> words) {
    alignas(T) static uintptr_t memory[(sizeof(T) + 7) / 8];
    copy(words.begin(), words.end(), memory);
    return reinterpret_cast<T &>(memory);
}

void trees() {
    map<int, int> ordered;
    set<int> unique;
    for (int i = 0; i < 200000; ++i) ordered[i] = i, unique.insert(i);
    int here = 0; // TREES
    here += ordered.size() + unique.size();
}

void others() {
    multimap<int, int> ordered;
    multiset<int> unique;
    unordered_map<int, int> table;
    unordered_set<int> keys;
    list<int> linked;
    static bitset<1000001> bits;
    bits.set();
    for (int i = 0; i < 200000; ++i) {
        ordered.insert({i, i}), unique.insert(i), table[i] = i, keys.insert(i), linked.push_back(i);
    }
    int here = 0; // OTHERS
    here += ordered.size() + unique.size() + table.size() + keys.size() + linked.size() + bits.count();
}

void opened() {
    static bitset<20000000> ones;
    ones.set();
    set<int> middle;
    for (int i = 0; i < 20000; ++i) middle.insert(i);
    int here = 0; // OPENED
    here += ones.count() + middle.size();
}

void early() {
    uintptr_t at = (uintptr_t)ring, self;
    // The end is no whole number of elements after the start.
    vector<int> &numbers = unconstructed<vector<int>>({at, at + 0x100000002, at + 0x200000000});
    optional<vector<int>> &maybe =
        unconstructed<optional<vector<int>>>({at, at + 0x100000002, at + 0x200000000, 1});
    priority_queue<int> &heap =
        unconstructed<priority_queue<int>>({at, at + 0x100000002, at + 0x200000000});
    initializer_list<int> &listed = unconstructed<initializer_list<int>>({at, 0x7ff712345678});
    map<int, int> &ordered = unconstructed<map<int, int>>({at, at, at, at, at, 5000000});
    set<int> &unique = unconstructed<set<int>>({at, at, at, at, at, 5000000});
    multimap<int, int> &ordered_multi = unconstructed<multimap<int, int>>({at, at, at, at, at, 5000000});
    multiset<int> &unique_multi = unconstructed<multiset<int>>({at, at, at, at, at, 5000000});
    list<int> &linked = unconstructed<list<int>>({at, at, 5000000});
    // Its root is the header in itself.
    map<int, int> &rooted = unconstructed<map<int, int>, 1>({});
    self = (uintptr_t)&rooted + 8;
    unconstructed<map<int, int>, 1>({self, self, self, self, self, 5000000});
    // Tables with one thing wrong each: no buckets, buckets that cannot be read, buckets that lead
    // elsewhere, and more elements than fit. The words are the buckets, their number, the first
    // element, the number of elements, and the maximum load factor (1).
    const uintptr_t one = 0x3f800000;
    unordered_map<int, int> &bucketless = unconstructed<unordered_map<int, int>, 1>({at, 0, at, 5000, one});
    unordered_map<int, int> &unreadable = unconstructed<unordered_map<int, int>, 2>({8, 8, at, 5000, one});
    unordered_map<int, int> &stranger = unconstructed<unordered_map<int, int>, 3>({at, 8, at, 5000, one});
    static uintptr_t buckets[8];
    unordered_map<int, int> &crowded = unconstructed<unordered_map<int, int>, 4>({});
    buckets[3] = (uintptr_t)&crowded + 16;
    unconstructed<unordered_map<int, int>, 4>({(uintptr_t)buckets, 8, at, 5000000, one});
    // A list of five elements whose third cannot be read.
    static struct Node { void *next, *back; int value; } first, second;
    list<int> &torn = unconstructed<list<int>, 1>({(uintptr_t)&first, (uintptr_t)&second, 5});
    first = {&second, &torn, 11};
    second = {(void *)16, &first, 22};
    // Constructed, but with too many buckets to look through.
    unordered_map<int, int> reserved, empty;
    reserved.reserve(40000000);
    reserved[1] = 2, reserved[3] = 4;
    int plain = 77;
    int here = plain; // EARLY
    here += 1;
}

list<int> made_list() {
    list<int> made{1, 2, 3};
    return made; // MADE_LIST
}
map<int, int> made_map() {
    map<int, int> made{{1, 2}, {3, 4}};
    return made; // MADE_MAP
}
set<int> made_set() {
    set<int> made{5, 6};
    return made; // MADE_SET
}
unordered_map<int, int> made_table() {
    unordered_map<int, int> made{{1, 2}};
    return made; // MADE_TABLE
}

int ordinary(const map<int, int> &given_map, const vector<int> &given_vector) {
    vector<int> numbers{1, 2, 3}, none;
    map<string, int> named{{"a", 1}, {"b", 2}};
    set<int> unique{5, 6};
    string word = "text";
    pair<int, string> both{1, "s"};
    unordered_map<int, int> table{{1, 10}, {2, 20}};
    unordered_set<int> keys{7};
    list<int> linked{1, 2, 3};
    deque<int> ends{4, 5};
    bitset<8> bits(5);
    optional<int> maybe = 3;
    // Far more elements for each bucket than usual, as the program asked for.
    unordered_map<int, int> loaded;
    loaded.max_load_factor(5000);
    for (int i = 0; i < 20000; ++i) loaded[i] = i;
    vector<int> long_vector(250);
    iota(long_vector.begin(), long_vector.end(), 0);
    deque<int> long_deque(long_vector.begin(), long_vector.end());
    optional<vector<int>> long_optional(long_vector), was_reset(long_vector);
    was_reset.reset();
    // Its elements are in order, so the heap keeps them as they are.
    priority_queue<int, vector<int>, greater<int>> long_heap(greater<int>(), long_vector);
    vector<bool> flags(250);
    for (int i = 0; i < 250; i += 3) flags[i] = true;
    int here = 0; // ORDINARY
    here += given_map.size() + given_vector.size();
    return here;
}

int main() {
    for (uintptr_t &word : ring) word = (uintptr_t)ring;
    string command;
    cin >> command;
    int total = 0;
    if (command == "TREES") trees();
    if (command == "OTHERS") others();
    if (command == "OPENED") opened();
    if (command == "EARLY") early();
    if (command == "MADE_LIST") total += made_list().size();
    if (command == "MADE_MAP") total += made_map().size();
    if (command == "MADE_SET") total += made_set().size();
    if (command == "MADE_TABLE") total += made_table().size();
    if (command == "ORDINARY") total += ordinary({{1, 2}, {3, 4}}, {7, 8});
    return total == 0;
}
"#;

/// The one row of a container that the hook does not show.
const NOT_SHOWN: &str = "too large to show, or not constructed yet";
/// The most rows that the hook gives a value.
const MOST_ROWS: i64 = 16_777_216;

/// A GDB of this test. It ends with this value, also when a check fails.
struct Running(Child);

impl std::ops::Deref for Running {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A program of `CONTAINERS` that stopped at its mark, in a GDB of this test with the hook. Both end
/// with this value, also when a check fails: a GDB that hangs takes more and more memory.
struct Stopped {
    gdb: Running,
    program: Process,
    dap: Dap,
    thread: i64,
}

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = self.gdb.kill();
        let _ = self.gdb.wait();
        // The system ends the program with its debugger. The next one uses the same files.
        let _ = self.program.wait(WAIT);
    }
}

impl Stopped {
    /// The function of `bare` that `mark` names, stopped at that mark. The one before has to be gone.
    fn at(bare: &Bare, mark: &str) -> Self {
        let line = line_in(CONTAINERS, mark);
        Self::at_line(bare, &adapter::gdb_launch_hook(), mark, line, |_| {})
    }

    /// As `at`, for any program, which reads `input`, and with `hook`. `started` gets GDB.
    fn at_line(
        bare: &Bare,
        hook: &str,
        input: &str,
        line: u32,
        started: impl FnOnce(&Child),
    ) -> Self {
        let files = [(bare.root.join("A.cpp"), vec![line])];
        Self::at_first(bare, hook, input, &files, started)
    }

    /// As `at_line`, stopped at the first of the breakpoints in `files`.
    fn at_first(
        bare: &Bare,
        hook: &str,
        input: &str,
        files: &[Breakpoints],
        started: impl FnOnce(&Child),
    ) -> Self {
        let generations = bare.directory.join("gen");
        std::fs::remove_dir_all(&generations).unwrap();
        std::fs::create_dir(&generations).unwrap();
        std::fs::write(bare.root.join("in.txt"), input).unwrap();
        let (gdb, mut dap) = bare.gdb(hook, &bare.environment());
        let gdb = Running(gdb);
        started(&gdb);
        // GDB gives a part of the rows of a value only to an editor that says that it asks for parts.
        let client = json!({"clientID": "atc-test", "adapterID": "atc", "pathFormat": "path",
                            "supportsVariablePaging": true});
        bare.begin_as(&mut dap, client, files);
        let program = Process::find(bare.launched().process).unwrap();
        let program = program.expect("the program is gone before its first breakpoint");
        let mut stopped = Self {
            gdb,
            program,
            dap,
            thread: 0,
        };
        bare.go(&bare.nonce, true, "");
        stopped.wait(WAIT);
        stopped
    }

    fn wait(&mut self, limit: Duration) {
        let event = self.dap.event_within("stopped", limit);
        let event = event.unwrap_or_else(|| panic!("no stop: {:?}", self.dap.events));
        self.thread = event["body"]["threadId"].as_i64().unwrap();
    }

    /// Goes on with `command`, and the program stops again.
    fn step(&mut self, command: &str) {
        self.dap.send(command, json!({"threadId": self.thread}));
        self.wait(Duration::from_secs(10));
    }

    /// The line at which the program is, from the stack, which the editor asks for at every stop.
    fn line(&mut self) -> u32 {
        let trace = json!({"threadId": self.thread});
        let trace = self.dap.request("stackTrace", trace);
        assert_eq!(trace["success"], true, "{trace}");
        let line = trace["body"]["stackFrames"][0]["line"].as_u64().unwrap();
        u32::try_from(line).unwrap()
    }

    /// What the Debug Console shows for a command of GDB, or why the command failed.
    fn run(&mut self, command: &str) -> Result<String, String> {
        let asked = json!({"expression": command, "context": "repl"});
        let answer = self.dap.request("evaluate", asked);
        match answer["body"]["result"].as_str() {
            Some(result) if answer["success"] == true => Ok(result.to_owned()),
            _ => Err(answer.to_string()),
        }
    }

    /// Sets the breakpoints of a file while the program stands. Fails if GDB does not answer soon.
    fn set(&mut self, file: &Breakpoints) -> Value {
        let asked = self.dap.send("setBreakpoints", breakpoints(file));
        let answer = self.dap.response_within(asked, Duration::from_secs(20));
        let answer = answer.unwrap_or_else(|| panic!("GDB hangs: {file:?}"));
        assert_eq!(answer["success"], true, "{answer}");
        answer
    }

    /// Waits until what GDB wrote, which the editor shows in its debug console, has `expected`.
    fn assert_told(&mut self, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let told: String = self
                .dap
                .events
                .iter()
                .filter(|event| event["event"] == "output")
                .filter_map(|event| event["body"]["output"].as_str())
                .collect();
            if told.contains(expected) {
                return;
            }
            assert!(
                self.dap.receive(Duration::from_millis(50)) && Instant::now() < deadline,
                "GDB did not say {expected:?}: {told}"
            );
        }
    }

    /// What GDB answers when the editor asks for `count` rows from `start` (for all if both are 0),
    /// and how long it took. Fails without an answer within `limit`.
    fn ask(
        &mut self,
        reference: &Value,
        (start, count): (i64, i64),
        limit: Duration,
    ) -> (Value, Duration) {
        let asked = Instant::now();
        let request = self.dap.send(
            "variables",
            json!({"variablesReference": reference, "start": start, "count": count}),
        );
        let answer = self.dap.response_within(request, limit);
        let answer = answer.unwrap_or_else(|| panic!("no answer within {limit:?}"));
        (answer, asked.elapsed())
    }

    /// The variables of `scope`, which the editor asks for at every stop, and how long GDB took.
    fn variables(&mut self, scope: &str, limit: Duration) -> (Variables, Duration) {
        let trace = json!({"threadId": self.thread, "levels": 1});
        let trace = self.dap.request("stackTrace", trace);
        let frame = &trace["body"]["stackFrames"][0]["id"];
        let scopes = self.dap.request("scopes", json!({"frameId": frame}));
        let scopes = scopes["body"]["scopes"].as_array().unwrap();
        let found = scopes.iter().find(|found| found["name"] == scope);
        let reference =
            &found.unwrap_or_else(|| panic!("no {scope} in {scopes:?}"))["variablesReference"];
        let (answer, took) = self.ask(reference, (0, 0), limit);
        assert_eq!(answer["success"], true, "{answer}");
        let variables = answer["body"]["variables"].as_array().unwrap().clone();
        (Variables(variables), took)
    }

    /// The names and values of `part` of the rows of a variable, as the editor shows them.
    fn rows(
        &mut self,
        variable: &Value,
        part: (i64, i64),
        limit: Duration,
    ) -> Vec<(String, String)> {
        let (answer, _) = self.ask(&variable["variablesReference"], part, limit);
        assert_eq!(answer["success"], true, "{variable}: {answer}");
        let rows = answer["body"]["variables"].as_array().unwrap().iter();
        let text = |row: &Value, name: &str| row[name].as_str().unwrap().to_owned();
        rows.map(|row| (text(row, "name"), text(row, "value")))
            .collect()
    }

    /// The values of all rows of a variable.
    fn values(&mut self, variable: &Value, limit: Duration) -> Vec<String> {
        let rows = self.rows(variable, (0, 0), limit);
        rows.into_iter().map(|(_, value)| value).collect()
    }

    /// The hook gives one row for this variable, which says why.
    fn assert_not_shown(&mut self, variable: &Value, limit: Duration) {
        let values = self.values(variable, limit);
        assert!(
            values.len() == 1 && values[0].contains(NOT_SHOWN),
            "{variable}: {values:?}"
        );
    }
}

struct Variables(Vec<Value>);

impl Variables {
    fn named(&self, name: &str) -> &Value {
        let found = self.0.iter().find(|variable| variable["name"] == name);
        found.unwrap_or_else(|| panic!("no {name} in {:?}", self.0))
    }

    /// How many rows GDB says that a variable has.
    fn count(&self, name: &str) -> i64 {
        let variable = self.named(name);
        let count = variable["indexedVariables"].as_i64();
        let count = count.or(variable["namedVariables"].as_i64());
        count.unwrap_or_else(|| panic!("no number of rows in {variable}"))
    }
}

/// GDB lists all elements of a value to count them, at every stop, unless its printer tells their
/// number. Those of GCC 16.1 do not for a map or a set: 200,000 elements in each took 9 s. Now the
/// list of variables comes at once, before and after a step, and the number of rows is right.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_large_containers_do_not_slow_down_a_stop() {
    const SOON: Duration = Duration::from_secs(2);
    let _quiet = quiet();
    let bare = Bare::of(CONTAINERS);
    // A map has a row for the key and one for the value of each element.
    for (mark, counts) in [
        ("TREES", &[("ordered", 400_000), ("unique", 200_000)][..]),
        (
            "OTHERS",
            &[
                ("ordered", 400_000),
                ("unique", 200_000),
                ("table", 400_000),
                ("keys", 200_000),
                ("linked", 200_000),
                ("bits", 1_000_001),
            ],
        ),
        ("OPENED", &[("ones", 1), ("middle", 20_000)]),
    ] {
        let mut stopped = Stopped::at(&bare, mark);
        for turn in ["stop", "step"] {
            let (variables, took) = stopped.variables("Locals", WAIT);
            eprintln!("{mark}: the variables came {took:?} after the {turn}");
            assert!(took < SOON, "{mark}: {took:?} after the {turn}");
            for (name, count) in counts {
                assert_eq!(variables.count(name), *count, "{mark}: {name}");
            }
            if turn == "stop" {
                stopped.step("next");
            } else if mark == "OPENED" {
                // GDB asks for the first row of an argument at every stop, so not even that one may
                // cost a list of all the others.
                stopped.assert_not_shown(variables.named("ones"), SOON);
                // The editor asks for all rows of a set at once. Each is read once.
                let middle = variables.named("middle");
                let values = stopped.values(middle, Duration::from_secs(10));
                let expected = (0..20_000).map(|value: i32| value.to_string());
                assert_eq!(values, expected.collect::<Vec<_>>());
            }
        }
    }
}

/// A container before its constructor holds whatever its memory held. The printers of GCC follow
/// that without an end, at the stop already or once the value is opened, and take more and more
/// memory. Whatever is in the containers here, GDB answers, the other variables have their values,
/// and the program goes on. An empty row list is left to a container that is empty.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_containers_before_their_constructors_do_not_hang_gdb() {
    const LIMIT: Duration = Duration::from_secs(10);
    let _quiet = quiet();
    let bare = Bare::of(CONTAINERS);
    let mut stopped = Stopped::at(&bare, "EARLY");
    let (variables, _) = stopped.variables("Locals", LIMIT);
    assert_eq!(variables.named("plain")["value"], "77");
    assert_eq!(variables.count("numbers"), MOST_ROWS);
    for name in ["numbers", "maybe", "heap", "listed"] {
        // What is there may be shown or not; the answer has to come.
        for part in [(0, 100), (16_000_000, 100)] {
            let reference = &variables.named(name)["variablesReference"];
            let (answer, took) = stopped.ask(reference, part, LIMIT);
            eprintln!("{name} {part:?}: {} after {took:?}", answer["success"]);
        }
    }
    for name in [
        "ordered",
        "unique",
        "ordered_multi",
        "unique_multi",
        "linked",
        "rooted",
        "bucketless",
        "stranger",
        "crowded",
        "reserved",
    ] {
        stopped.assert_not_shown(variables.named(name), LIMIT);
    }
    let unreadable = stopped.values(variables.named("unreadable"), LIMIT);
    assert!(
        unreadable.len() == 1 && unreadable[0].contains("<error"),
        "{unreadable:?}"
    );
    // What can be read is there, and an error stands for each element after it.
    let torn = stopped.rows(variables.named("torn"), (0, 0), LIMIT);
    assert_eq!(torn.len(), 5, "{torn:?}");
    assert_eq!((torn[0].1.as_str(), torn[1].1.as_str()), ("11", "22"));
    for (name, value) in &torn[2..] {
        assert!(
            name.starts_with("<error>") && value.contains("<error"),
            "{torn:?}"
        );
    }
    let empty = stopped.values(variables.named("empty"), LIMIT);
    assert!(empty.is_empty(), "{empty:?}");
    stopped.step("next");
    drop(stopped);

    // A value that a function returned is no longer where it was made. It is correct all the same.
    let mut stopped = Stopped::at(&bare, "MADE_LIST");
    stopped.step("stepOut");
    let (returned, _) = stopped.variables("Return", LIMIT);
    let values = stopped.values(returned.named("(return)"), LIMIT);
    assert_eq!(values, ["1", "2", "3"]);
    // The Debug Console lists its elements without asking for their number.
    let print = json!({"expression": "print $", "context": "repl"});
    let print = stopped.dap.send("evaluate", print);
    let printed = stopped.dap.response_within(print, LIMIT).unwrap();
    let text = printed["body"]["result"].as_str().unwrap_or_default();
    assert!(
        text.trim_end().ends_with("= {[0] = 1, [1] = 2, [2] = 3}"),
        "{printed}"
    );
}

/// The elements of ordinary containers, whole and in parts that begin anywhere. This passes with the
/// hook from before the printers told numbers of their own as well: the same values are shown.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_containers_show_the_same_elements_whole_and_in_parts() {
    const LIMIT: Duration = Duration::from_secs(30);
    let _quiet = quiet();
    let bare = Bare::of(CONTAINERS);
    let mut stopped = Stopped::at(&bare, "ORDINARY");
    let (mut variables, _) = stopped.variables("Locals", LIMIT);
    let (arguments, _) = stopped.variables("Arguments", LIMIT);
    variables.0.extend(arguments.0);
    assert_eq!(variables.named("word")["value"], "\"text\"");
    for (name, expected) in [
        ("numbers", &["1", "2", "3"][..]),
        ("none", &[]),
        ("named", &["\"a\"", "1", "\"b\"", "2"]),
        ("unique", &["5", "6"]),
        ("both", &["1", "\"s\""]),
        ("keys", &["7"]),
        ("linked", &["1", "2", "3"]),
        ("ends", &["4", "5"]),
        // One row for each bit that is set.
        ("bits", &["1", "1"]),
        ("maybe", &["3"]),
        ("was_reset", &[]),
        ("given_map", &["1", "2", "3", "4"]),
        ("given_vector", &["7", "8"]),
    ] {
        let values = stopped.values(variables.named(name), LIMIT);
        assert_eq!(values, expected, "{name}");
        assert_eq!(variables.count(name), values.len() as i64, "{name}");
    }
    // The order of an unordered map is not fixed.
    let mut table = stopped.values(variables.named("table"), LIMIT);
    table.sort();
    assert_eq!(table, ["1", "10", "2", "20"]);
    let loaded = stopped.values(variables.named("loaded"), LIMIT);
    let mut loaded = loaded
        .iter()
        .map(|value| value.parse::<i32>().unwrap())
        .collect::<Vec<_>>();
    loaded.sort_unstable();
    let twice = (0..20_000).flat_map(|value| [value, value]);
    assert_eq!(loaded, twice.collect::<Vec<_>>());

    // The editor asks for 100 rows of an array at a time, wherever the user looks first.
    for name in [
        "long_vector",
        "long_deque",
        "long_optional",
        "long_heap",
        "flags",
    ] {
        assert_eq!(variables.count(name), 250, "{name}");
        for (start, count) in [(200, 50), (0, 100), (100, 100)] {
            let rows = stopped.rows(variables.named(name), (start, count), LIMIT);
            let expected = (start..start + count).map(|index| {
                let value = match name {
                    "flags" => (index % 3 == 0).to_string(),
                    _ => index.to_string(),
                };
                (format!("[{index}]"), value)
            });
            assert_eq!(rows, expected.collect::<Vec<_>>(), "{name} from {start}");
        }
    }
    drop(stopped);

    for (mark, expected) in [
        ("MADE_MAP", &["1", "2", "3", "4"][..]),
        ("MADE_SET", &["5", "6"]),
        ("MADE_TABLE", &["1", "2"]),
    ] {
        let mut stopped = Stopped::at(&bare, mark);
        stopped.step("stepOut");
        let (returned, _) = stopped.variables("Return", LIMIT);
        let values = stopped.values(returned.named("(return)"), LIMIT);
        assert_eq!(values, expected, "{mark}");
    }
}

// ---------------------------------------------------------------------------------------------
// Source lines in any text. GDB reads the output of its commands in the code page of Windows.

/// The word 初期化 in the code page of Japanese (932), which is how some sources are saved.
const WORD_932: &[u8] = b"\x8f\x89\x8a\xfa\x89\xbb";

/// A program whose lines have text in UTF-8, and in code page 932 where it says `{932}`. At least
/// one of the two cannot be read in the code pages of a Japanese (932), an English (1252), and a
/// UTF-8 (65001) Windows.
const TEXTS: &str = r#"#include <string>
using namespace std;

int add(int a, int b) { // 関数に入る（初期化）
    int c = a + b; // {932} 入力
    return c; // 使う 日本語 // RETURN
}

int main() {
    int x = 0; // START
    x += 1; // 初期化 // WORD
    x += 2; // {932}
    x += 3; // 入力
    x += 4; // 使う 日本語
    x += 5; // 最大値 答え 距離
    x += 6; // 全角（記号）：、。「」！？～
    x += 7; //　全角　スペース　
    x += 8; // 絵文字 🦀🎉 👨‍👩‍👧
    x += 9; // 数学 ≤ ≥ → Σ ∞ √ ∈ π × ÷
    x += 10; // é ü ñ 한국어 中文
    string s = "日本語の文字列 初期化";
    string t = "{932}";
    x = add(x, 1); // 入力 {932} // CALL
    x += s.size() + t.size(); // 初期化 // AFTER
    x += 11; // 入力
    x += 12; // {932} 初期化 // LATER
    return x == 0; // 使う
}
"#;

/// `text` with the word in code page 932 in place of `{932}`.
fn with_932(text: &str) -> Vec<u8> {
    let parts = text.split("{932}").map(str::as_bytes);
    parts.collect::<Vec<_>>().join(WORD_932)
}

/// GDB's debug adapter selects the thread with a command before it steps and before it gives the
/// stack. That prints the source line, and where the code page of Windows could not read the line,
/// the adapter dropped the step. The user goes on from every line, and sees where the program is.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_lines_with_any_text_are_stepped_through() {
    let _quiet = quiet();
    let bare = Bare::of(with_932(TEXTS));
    let line = |mark| line_in(TEXTS, mark);
    let hook = adapter::gdb_launch_hook();
    let mut stopped = Stopped::at_line(&bare, &hook, "", line("START"), |_| {});
    assert_eq!(stopped.line(), line("START"));
    for next in line("START") + 1..=line("CALL") {
        stopped.step("next");
        assert_eq!(stopped.line(), next);
        if next == line("WORD") {
            let expected = format!("{next}\t    x += 1; // 初期化 // WORD\n");
            let frame = stopped.run("frame").unwrap();
            assert!(frame.ends_with(&expected), "{frame:?}");
        }
    }
    // Into the function, whose lines have such text as well, through it, and out of it.
    stopped.step("stepIn");
    assert_eq!(stopped.line(), line("RETURN") - 1);
    stopped.step("next");
    assert_eq!(stopped.line(), line("RETURN"));
    stopped.step("stepOut");
    assert_eq!(stopped.line(), line("CALL"));
    stopped.step("next");
    assert_eq!(stopped.line(), line("AFTER"));
    // On to a breakpoint, and to the end.
    let set = stopped.dap.request(
        "setBreakpoints",
        json!({"source": {"path": bare.root.join("A.cpp")},
               "breakpoints": [{"line": line("LATER")}]}),
    );
    assert_eq!(set["success"], true, "{set}");
    stopped.step("continue");
    assert_eq!(stopped.line(), line("LATER"));
    let proceed = json!({"threadId": stopped.thread});
    stopped.dap.request("continue", proceed);
    let exited = stopped.dap.event("exited");
    assert_eq!(exited["body"]["exitCode"], 0, "{exited}");
}

/// The hook reads output that the code page cannot read in another way. It does not run the command
/// again for that, a command that fails after such output still fails, and other output is as it was.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_command_with_any_output_runs_once_and_fails_if_it_fails() {
    let _quiet = quiet();
    let bare = Bare::of(with_932(TEXTS));
    let start = line_in(TEXTS, "START");
    let mut stopped = Stopped::at_line(&bare, &adapter::gdb_launch_hook(), "", start, |_| {});
    let counted = "set $runs = $runs + 1\necho 初期化 {932}\\n\n";
    std::fs::write(bare.root.join("counted.gdb"), with_932(counted)).unwrap();
    let failing = format!("{counted}print nothing_has_this_name\n");
    std::fs::write(bare.root.join("failing.gdb"), with_932(&failing)).unwrap();

    stopped.run("set $runs = 0").unwrap();
    let written = stopped.run("source counted.gdb").unwrap();
    assert!(
        written.starts_with("初期化 ") && written.ends_with('\n'),
        "{written:?}"
    );
    assert_eq!(stopped.run("output $runs").unwrap(), "1");
    let failure = stopped.run("source failing.gdb").unwrap_err();
    assert!(failure.contains("nothing_has_this_name"), "{failure}");
    assert_eq!(stopped.run("output $runs").unwrap(), "2");
    assert_eq!(
        stopped.run(&format!("list {start},{start}")).unwrap(),
        format!("{start}\t    int x = 0; // START\n")
    );
}

// ---------------------------------------------------------------------------------------------
// Many breakpoints. GDB writes a line or two for each one into a pipe that nothing empties while it
// sets those of a request (DBG1_WINDOWS_SPEC.md 16.4). A test sends less than 64 KiB at once: what
// GDB does not take would keep the test from going on.

/// The line of the first of the many statements of `counting`.
const FIRST: u32 = 3;

/// A program of `count` statements, one on each line, with a comment that `comment` gives.
fn counting(count: u32, comment: impl Fn(u32) -> &'static str) -> String {
    let statements: String = (0..count)
        .map(|index| format!("    n += 1; // {}\n", comment(index)))
        .collect();
    format!("int main() {{\n    int n = 0;\n{statements}    return n == 0;\n}}\n")
}

/// `count` lines from the first statement on.
fn first_lines(count: u32) -> Vec<u32> {
    (FIRST..FIRST + count).collect()
}

/// The program stands at the first statement, `next` goes on line by line, and GDB told of every
/// breakpoint up to number `count`.
fn assert_goes_on(stopped: &mut Stopped, count: usize) {
    assert_eq!(stopped.line(), FIRST);
    for next in FIRST + 1..FIRST + 10 {
        stopped.step("next");
        assert_eq!(stopped.line(), next);
    }
    stopped.assert_told(&format!("Breakpoint {count} "));
}

/// The breakpoints that are left in older contests: some of the files are gone, some have the name of
/// the source that runs, and some are in folders whose names the code page of Windows cannot read.
fn older_contests(root: &Path, files: u32, each: u32) -> Vec<Breakpoints> {
    let file = |index: u32| {
        let contest = match index % 5 {
            0 => format!("第{index}回の日本語のフォルダ"),
            _ => format!("abc{index:03}"),
        };
        let folder = root.join("older").join(contest);
        let source = folder.join(["A.cpp", "B.cpp", "C.cpp"][index as usize % 3]);
        if index.is_multiple_of(2) {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(&source, counting(each, |_| "older")).unwrap();
        }
        (source, first_lines(each))
    };
    (0..files).map(file).collect()
}

/// With about 20 breakpoints, in one file or left in others, GDB hung and no program started.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_many_breakpoints_do_not_keep_a_program_from_starting() {
    let _quiet = quiet();
    let bare = Bare::of(counting(140, |_| "plain"));
    let source = bare.root.join("A.cpp");
    let one_file = vec![(source.clone(), first_lines(40))];
    let mut ten_files = older_contests(&bare.root, 9, 10);
    ten_files.push((source.clone(), first_lines(10)));
    // Only one breakpoint is in the source that runs.
    let mut a_year = older_contests(&bare.root, 120, 4);
    a_year.insert(60, (source.clone(), first_lines(1)));

    for (case, files) in [
        ("one file", one_file),
        ("ten files", ten_files),
        ("a year", a_year),
    ] {
        let count = files.iter().map(|(_, lines)| lines.len()).sum();
        let sent: usize = files
            .iter()
            .map(|file| 120 + breakpoints(file).to_string().len())
            .sum();
        assert!(sent < 60_000, "{case}: {sent} bytes");
        let hook = adapter::gdb_launch_hook();
        let mut stopped = Stopped::at_first(&bare, &hook, "", &files, |_| {});
        assert_goes_on(&mut stopped, count);

        // As many again while the program stands.
        if case == "one file" {
            let set = stopped.set(&(source.clone(), first_lines(40 + 120)[40..].to_vec()));
            let set = set["body"]["breakpoints"].as_array().unwrap();
            // The program has 140 statements and a last line.
            assert!(set[..100].iter().all(|set| set["verified"] == true));
            stopped.assert_told("Breakpoint 160 ");
            stopped.step("continue");
            assert_eq!(stopped.line(), FIRST + 40);
        }
        eprintln!("{case}: {count} breakpoints in {} files", files.len());
    }
}

/// The thread that empties the pipe for the editor ended at the first path that the code page of
/// Windows cannot read. What GDB wrote never came again, and the pipe was full some time later,
/// however slowly breakpoints were added.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_path_with_any_text_does_not_stop_the_messages_of_gdb() {
    let _quiet = quiet();
    let bare = Bare::of(counting(20, |_| "plain"));
    let files = [
        (bare.root.join(r"日本語のフォルダ\A.cpp"), first_lines(1)),
        (bare.root.join("A.cpp"), first_lines(1)),
    ];
    let hook = adapter::gdb_launch_hook();
    let mut stopped = Stopped::at_first(&bare, &hook, "", &files, |_| {});
    for index in 0..20 {
        let other = bare.root.join(format!("other{index}.cpp"));
        stopped.set(&(other, first_lines(5)));
    }
    assert_goes_on(&mut stopped, 102);
}

/// As the usual lines, those with any text take many breakpoints, and the program goes on from them.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_many_breakpoints_on_lines_with_any_text_are_stepped_through() {
    const COMMENTS: [&str; 7] = [
        "日本語",
        "初期化",
        "入力",
        "使う",
        "全角（記号）",
        "絵文字 🦀",
        "数学 ≤ → Σ",
    ];
    let _quiet = quiet();
    let bare = Bare::of(counting(60, |index| COMMENTS[index as usize % 7]));
    let files = [(bare.root.join("A.cpp"), first_lines(40))];
    let hook = adapter::gdb_launch_hook();
    let mut stopped = Stopped::at_first(&bare, &hook, "", &files, |_| {});
    assert_goes_on(&mut stopped, 40);
    stopped.step("continue");
    assert_eq!(stopped.line(), FIRST + 10);
}

/// Python before the hook that makes `os.dup2` fail at the calls in `calls`, counted from the first
/// call of the hook. `body` is what a call does then, with `real` as the function of the system.
fn failing_dup2(calls: &str, body: &str) -> String {
    format!(
        "import os\nreal = os.dup2\ncalls = []\n\
         def dup2(old, new, inheritable=True):\n    calls.append(new)\n    \
         if len(calls) in ({calls},):\n        {body}\n    \
         return real(old, new, inheritable)\nos.dup2 = dup2\n"
    )
}

/// A failure of `os.dup2` that says which call it was, and one that closed the descriptor before.
const RAISE: &str = "raise OSError('injected %d' % len(calls))";
const CLOSE: &str = "try: os.close(new)\n        except OSError: pass\n        \
                     raise OSError('injected %d' % len(calls))";

/// How many descriptors GDB has open.
const DESCRIPTORS: &str = "python exec(\"import os\\nfor end in range(512):\\n    \
                           try: os.fstat(end); print('open')\\n    except OSError: pass\")";

/// The parts of GDB that the hook uses to give what GDB writes more room are no interface: another
/// version may have others. Whatever goes wrong with them, the program starts, stops, and ends as it
/// did before, the user is told once, and nothing stays open.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_without_more_room_for_its_messages_works_as_before() {
    let _quiet = quiet();
    let bare = Bare::of(counting(20, |_| "plain"));
    let body = adapter::gdb_launch_hook_body();
    let raising =
        |what: &str| format!("def no(*all):\n    raise OSError('injected')\n{what} = no\n");
    let with = |before: &str| format!("{before}{body}");
    let late = "import _winapi\n".to_owned() + &raising("_winapi.PeekNamedPipe");
    let second_descriptor = "import msvcrt\nreal = msvcrt.open_osfhandle\ncalls = []\n\
                             def second(*all):\n    calls.append(1)\n    if len(calls) == 2:\n        \
                             raise OSError('injected')\n    return real(*all)\n\
                             msvcrt.open_osfhandle = second\n";
    // What the hook finds in place of the server of GDB, which itself goes on with its own.
    let server = "    server = dap.server\n";
    assert_eq!(body.matches(server).count(), 1);
    let finding = |other: &str| body.replace(server, &format!("    server = {other}\n"));
    let mut descriptors = None;
    // The hook, what the debug console says, and whether the messages of GDB survive a path with any
    // text.
    for (case, hook, expected, survives) in [
        ("as it is", body.to_owned(), "", true),
        // Other parts.
        (
            "no server",
            finding("None"),
            "(this GDB has no known pipe for it)",
            false,
        ),
        (
            "another name",
            finding("object()"),
            "(this GDB has no known pipe for it)",
            false,
        ),
        (
            "another kind",
            finding("type('Other', (), {'_child_stream': 7})"),
            "has no attribute 'fileno'",
            false,
        ),
        (
            "another thread",
            with(
                "import threading, time\n\
                 threading.Thread(target=time.sleep, args=(2,), daemon=True).start()\n",
            ),
            "(another thread may read the pipe already)",
            false,
        ),
        (
            "no pipe",
            with("import stat\nstat.S_ISFIFO = lambda mode: False\n"),
            "(GDB does not write to a pipe)",
            false,
        ),
        // Failures on the way.
        (
            "no copy",
            with(&("import os\n".to_owned() + &raising("os.dup"))),
            "(injected)",
            true,
        ),
        (
            "no new pipe",
            with(&("import _winapi\n".to_owned() + &raising("_winapi.CreatePipe"))),
            "(injected)",
            true,
        ),
        ("no descriptor", with(second_descriptor), "(injected)", true),
        (
            "first",
            with(&failing_dup2("1", RAISE)),
            "(injected 1)",
            true,
        ),
        (
            "second",
            with(&failing_dup2("2", RAISE)),
            "(injected 2)",
            true,
        ),
        (
            "third",
            with(&failing_dup2("3", RAISE)),
            "(injected 3)",
            true,
        ),
        (
            "first, closed",
            with(&failing_dup2("1", CLOSE)),
            "(injected 1)",
            true,
        ),
        (
            "second, closed",
            with(&failing_dup2("2", CLOSE)),
            "(injected 2)",
            true,
        ),
        (
            "third, closed",
            with(&failing_dup2("3", CLOSE)),
            "(injected 3)",
            true,
        ),
        ("after it was replaced", with(&late), "(injected)", true),
    ] {
        // What GDB wrote before the hook is not lost either.
        let early = "import gdb\ngdb.write('written before\\n', gdb.STDERR)\n";
        let hook = adapter::gdb_launch_hook_with(&format!("{early}{hook}"));
        let mut files = vec![(bare.root.join("A.cpp"), first_lines(3))];
        if survives {
            let other = bare.root.join(r"日本語のフォルダ\A.cpp");
            files.insert(0, (other, first_lines(1)));
        }
        let mut stopped = Stopped::at_first(&bare, &hook, "", &files, |_| {});
        assert_goes_on(&mut stopped, if survives { 4 } else { 3 });
        stopped.assert_told("written before\n");
        let warning = "GDB may hang with many breakpoints";
        if expected.is_empty() {
            let told = format!("{:?}", stopped.dap.events);
            assert!(!told.contains(warning), "{case}: {told}");
        } else {
            stopped.assert_told(warning);
            stopped.assert_told(expected);
        }
        let open = stopped.run(DESCRIPTORS).unwrap().matches("open").count();
        assert_eq!(*descriptors.get_or_insert(open), open, "{case}");
        let proceed = json!({"threadId": stopped.thread});
        stopped.dap.request("continue", proceed);
        let exited = stopped.dap.event("exited");
        assert_eq!(exited["body"]["exitCode"], 0, "{case}: {exited}");
        eprintln!("{case}: {open} descriptors");
    }
}

/// Where the pipe of GDB can be neither replaced nor put back, GDB might hang at any time, or its
/// messages go nowhere. It ends before a program exists, and the reason is recorded.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_whose_messages_were_lost_ends_before_a_program_exists() {
    let _quiet = quiet();
    let bare = Bare::of(counting(20, |_| "plain"));
    let body = adapter::gdb_launch_hook_body();
    // Closing the copies fails too, which must not hide the reason.
    let unclosed = failing_dup2("2, 3", CLOSE)
        + "close = os.close\ndef never(end):\n    close(end)\n    if len(calls) >= 3:\n        \
           raise OSError('not closed')\nos.close = never\n";
    let unknown = failing_dup2("2", CLOSE)
        + "import ctypes\nload = ctypes.WinDLL\ndef none(name, **all):\n    \
           if name == 'kernelbase':\n        raise OSError('no kernelbase')\n    \
           return load(name, **all)\nctypes.WinDLL = none\n";
    for (case, before, first, second) in [
        (
            "first",
            failing_dup2("2, 3", RAISE),
            "injected 2",
            "injected 3",
        ),
        (
            "second",
            failing_dup2("2, 4", CLOSE),
            "injected 2",
            "injected 4",
        ),
        (
            "third",
            failing_dup2("3, 6", CLOSE),
            "injected 3",
            "injected 6",
        ),
        // It says that it did, but did nothing.
        (
            "not put back",
            failing_dup2(
                "3, 5",
                "if len(calls) == 3: raise OSError('injected 3')\n        return new",
            ),
            "injected 3",
            "descriptor 1 is something else",
        ),
        ("cannot be compared", unknown, "injected 2", "no kernelbase"),
        ("not closed", unclosed, "injected 2", "injected 3"),
    ] {
        let generations = bare.directory.join("gen");
        std::fs::remove_dir_all(&generations).unwrap();
        std::fs::create_dir(&generations).unwrap();
        let hook = adapter::gdb_launch_hook_with(&format!("{before}{body}"));
        let (gdb, mut dap) = bare.gdb(&hook, &bare.environment());
        let mut gdb = Running(gdb);
        dap.send("initialize", json!({"adapterID": "atc"}));
        dap.send(
            "launch",
            json!({"program": bare.root.join(PROGRAM), "cwd": bare.root}),
        );
        let status = until("the end of GDB", WAIT, || gdb.try_wait().unwrap());
        assert_eq!(status.code(), Some(adapter::HOOK_FAILED), "{case}");
        let failed = bare.record::<Failed>("failed").expect(case);
        assert!(
            failed.message.contains(first) && failed.message.contains(second),
            "{case}: {failed:?}"
        );
        assert!(bare.record::<Launched>("launched").is_none(), "{case}");
        assert!(dap.closed(WAIT) && dap.responses.is_empty(), "{case}");
        eprintln!("{case}: {}", failed.message);
    }
}

/// The same with the host of the product and an owner: the user sees the reason, the solution does
/// not run, and nothing is left. The next session works, also one that keeps the pipe of GDB. The
/// faults come from a file that the Python in GDB runs when it starts.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_session_whose_messages_were_lost_fails_with_the_reason_and_the_next_one_runs() {
    let _quiet = quiet();
    let machine = Machine::new();
    let site = machine.temp.path().join("site");
    std::fs::create_dir(&site).unwrap();
    // GDB calls it three times itself before the hook.
    let faults = |calls: &str| {
        let fault = failing_dup2(calls, CLOSE);
        std::fs::write(site.join("sitecustomize.py"), fault).unwrap();
    };

    faults("5, 6");
    let mut session = machine.start("plain");
    session.claim();
    let mut adapter = session.adapter_with(&[("PYTHONPATH", &site)]);
    adapter.dap.send("initialize", json!({"adapterID": "atc"}));
    adapter.wait_end();
    session.ended(adapter.start);
    let completion = session.completion();
    let EndReason::LaunchFailed(message) = &completion.reason else {
        panic!("{completion:?}");
    };
    eprintln!("{message}");
    assert!(
        message.contains("injected 5") && message.contains("injected 6"),
        "{message}"
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    assert!(!machine.reached_main());
    session.assert_removed();

    faults("5");
    for environment in [vec![("PYTHONPATH", site.as_path())], Vec::new()] {
        let mut session = machine.start("plain");
        session.claim();
        let mut adapter = session.adapter_with(&environment);
        session.launch(&mut adapter, &[]);
        assert_eq!(session.run_to_end(&mut adapter), 0);
        let completion = session.completion();
        assert!(!completion.reason.is_failure(), "{completion:?}");
        assert_eq!(completion.reclaim, Reclaim::Reclaimed);
        assert!(machine.reached_main());
        let told = adapter.dap.events.iter().any(|event| {
            let output = event["body"]["output"].as_str();
            output.is_some_and(|output| output.contains("(injected 5)"))
        });
        assert_eq!(told, !environment.is_empty(), "{:?}", adapter.dap.events);
        session.assert_removed();
    }
}

// ---------------------------------------------------------------------------------------------
// Measurements.

/// Threads that keep every processor busy until they are dropped.
struct Load {
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Load {
    fn start() -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let running = std::sync::Arc::new(AtomicBool::new(true));
        let count = std::thread::available_parallelism().map_or(4, |count| count.get());
        let threads = (0..count)
            .map(|_| {
                let running = std::sync::Arc::clone(&running);
                std::thread::spawn(move || {
                    let mut spin = 0_u64;
                    while running.load(Ordering::Relaxed) {
                        spin = std::hint::black_box(spin.wrapping_add(1));
                    }
                })
            })
            .collect();
        Self { running, threads }
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.running
            .store(false, std::sync::atomic::Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// S-8 (DBG1_WC3B1_REVIEW_R1.md 9): how often the end of a session with GDB is not proved, for an
/// ordinary program, one that leaves a child and lets go of its handles, the same under a load on
/// every processor, and a Stop while the program runs; how long the end takes from the exit of the
/// program (or the Stop) to the end of the session, which includes the end of the job, the proof
/// of the ledger, and the removal; and whether the host's own record, which is independent of the
/// owner's proof, said that the job was empty. `ATC_TEST_GDB_ROUNDS` sets the rounds of each kind
/// (10 by default). Fails if a session was not reclaimed.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_measure_how_often_the_end_of_a_session_is_proved() {
    let _quiet = quiet();
    let rounds = std::env::var("ATC_TEST_GDB_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(10_usize);
    let machine = Machine::new();
    let mut failures = Vec::new();
    for (kind, command, loaded) in [
        ("ordinary", "plain", false),
        ("child left behind", "spawn", false),
        ("ordinary under load", "plain", true),
        ("child under load", "spawn", true),
        ("stop while running", "loop", false),
    ] {
        let load = loaded.then(Load::start);
        let mut times = Vec::new();
        let (mut reclaimed, mut host_proved, mut host_unproved, mut host_unseen) = (0, 0, 0, 0);
        for _ in 0..rounds {
            let mut session = machine.start(command);
            session.claim();
            let mut adapter = session.adapter();
            session.launch(&mut adapter, &[]);
            // `stop_when_asked` gives the notice of the end itself: once it is read, the owner may
            // remove the session, so a second one could find nothing to write to.
            let ended = if command == "loop" {
                session.wait_for_output(1, Stream::Stdout, "out loop");
                let ended = Instant::now();
                session.end();
                session.stop_when_asked(&mut adapter);
                ended
            } else {
                session.exited(&mut adapter, true);
                let ended = Instant::now();
                adapter.dap.event("terminated");
                session.notice(adapter.start, EditorEvent::Disconnecting);
                adapter.dap.send("disconnect", json!({"restart": false}));
                adapter.wait_end();
                ended
            };
            // The host published its record before it ended; the owner may have removed it since.
            let record = SessionDir::open(&machine.store().sessions, &session.id)
                .ok()
                .and_then(|directory| {
                    directory
                        .adapters
                        .read::<AdapterResult>(&numbered(1, "result"))
                        .ok()
                        .flatten()
                });
            match record {
                Some(result) if result.left.reclaimed => host_proved += 1,
                Some(_) => host_unproved += 1,
                None => host_unseen += 1,
            }
            if command != "loop" {
                session.ended(adapter.start);
            }
            let completion = session.completion();
            times.push(ended.elapsed());
            if completion.reclaim == Reclaim::Reclaimed {
                reclaimed += 1;
            } else {
                failures.push(format!("{kind}: {completion:?}"));
            }
        }
        drop(load);
        times.sort();
        eprintln!(
            "S-8 {kind}: reclaimed {reclaimed}/{rounds}; host record reclaimed {host_proved}, \
             not reclaimed {host_unproved}, not seen {host_unseen}; end took min {:?}, median {:?}, \
             max {:?}",
            times[0],
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// N-5 (DBG1_WC3B2_REVIEW_R1.md): an editor that gives the host one handle for its standard input
/// and output (a pipe that goes both ways). Measured here: whether the host starts GDB and lets go of
/// the handle once, whether GDB speaks the protocol over it, and whether the end reaches the editor.
/// Whatever GDB does with it, the session ends and its job is proved to be empty. VS Code gives
/// separate pipes, so what is particular to it stays for DBG1-WF.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_measure_one_handle_for_the_input_and_the_output_of_the_host() {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING, PIPE_ACCESS_DUPLEX};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
        PeekNamedPipe,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
        STARTUPINFOW,
    };

    let _quiet = quiet();
    let machine = Machine::new();
    let mut session = machine.start("plain");
    session.claim();
    let wide = |text: &std::ffi::OsStr| text.encode_wide().chain([0]).collect::<Vec<u16>>();

    // A pipe that goes both ways, and its other end for the host, which it inherits once.
    let name = format!(
        r"\\.\pipe\atc-test-one-handle-{}",
        Nonce::random().unwrap().as_str()
    );
    let inherit = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap(),
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: plain system calls; every handle is owned or closed here.
    let (server, client) = unsafe {
        let server = CreateNamedPipeW(
            wide(name.as_ref()).as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            65536,
            65536,
            0,
            std::ptr::null(),
        );
        assert!(!server.is_null() && server as isize != -1);
        let client = CreateFileW(
            wide(name.as_ref()).as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            &inherit,
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        assert!(!client.is_null() && client as isize != -1);
        ConnectNamedPipe(server, std::ptr::null_mut());
        (
            File::from_raw_handle(server),
            OwnedHandle::from_raw_handle(client),
        )
    };
    let errors = machine.temp.path().join("host-errors.txt");
    let errors_file = File::create(&errors).unwrap();
    let errors_handle = {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut copy = std::ptr::null_mut();
        // SAFETY: plain system call; the copy is closed below.
        unsafe {
            assert_ne!(
                DuplicateHandle(
                    GetCurrentProcess(),
                    errors_file.as_raw_handle(),
                    GetCurrentProcess(),
                    &mut copy,
                    0,
                    1,
                    DUPLICATE_SAME_ACCESS,
                ),
                0
            );
        }
        copy
    };
    let mut line = wide(
        format!(
            r#""{}" debugger adapter-host --session {} --instance {INSTANCE} --start 1"#,
            machine.atc.display(),
            session.id
        )
        .as_ref(),
    );
    let mut variables = std::env::vars_os()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("LOCALAPPDATA"))
        .collect::<Vec<_>>();
    variables.push(("LOCALAPPDATA".into(), machine.base.clone().into()));
    variables.sort_by_key(|(name, _)| name.to_ascii_uppercase());
    let mut environment = Vec::new();
    for (name, value) in variables {
        let mut variable = name;
        variable.push("=");
        variable.push(value);
        environment.extend(wide(&variable));
    }
    environment.push(0);
    let directory = wide(machine.temp.path().as_os_str());
    use std::os::windows::io::AsRawHandle as _;
    let shared = client.as_raw_handle();
    let mut startup = STARTUPINFOW {
        cb: u32::try_from(size_of::<STARTUPINFOW>()).unwrap(),
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: shared,
        hStdOutput: shared,
        hStdError: errors_handle,
        // SAFETY: the rest of the structure may be zero.
        ..unsafe { std::mem::zeroed() }
    };
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: every pointer refers to a value that lives during the call.
    let created = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast(),
            directory.as_ptr(),
            &raw mut startup,
            &mut made,
        )
    };
    assert_ne!(created, 0);
    // SAFETY: the handles were made for this process by the call, and are closed here.
    let host = unsafe {
        CloseHandle(made.hThread);
        CloseHandle(errors_handle);
        OwnedHandle::from_raw_handle(made.hProcess)
    };
    drop(client);

    // One thread at a time on our end: a request, then what comes until its answer.
    let mut server = server;
    let readable = |server: &File| {
        use std::os::windows::io::AsRawHandle as _;
        let mut available = 0_u32;
        // SAFETY: plain system call on an open handle.
        let ok = unsafe {
            PeekNamedPipe(
                server.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(available)
    };
    let mut buffer = Vec::new();
    let mut seq = 0;
    let mut exchange =
        |server: &mut File, command: &str, arguments: Value, until: &str, limit: Duration| {
            seq += 1;
            let body =
                serde_json::to_vec(&json!({"seq": seq, "type": "request", "command": command,
                                              "arguments": arguments}))
                .unwrap();
            let written = server
                .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
                .and_then(|()| server.write_all(&body));
            if written.is_err() {
                return Err("the pipe is closed".to_owned());
            }
            let deadline = Instant::now() + limit;
            loop {
                match readable(server) {
                    None => return Err("the other end closed the pipe".to_owned()),
                    Some(0) if Instant::now() >= deadline => {
                        return Err(format!("no {until} within {limit:?}"));
                    }
                    Some(0) => std::thread::sleep(Duration::from_millis(10)),
                    Some(count) => {
                        let mut chunk = vec![0; count as usize];
                        server.read_exact(&mut chunk).unwrap();
                        buffer.extend(chunk);
                        if String::from_utf8_lossy(&buffer).contains(until) {
                            return Ok(());
                        }
                    }
                }
            }
        };
    let initialized = exchange(
        &mut server,
        "initialize",
        json!({"clientID": "atc-test", "adapterID": "atc", "pathFormat": "path"}),
        "\"initialized\"",
        Duration::from_secs(20),
    );
    let started = session
        .files()
        .adapters
        .read::<AdapterProcess>(&numbered(1, "process"))
        .unwrap()
        .is_some();
    eprintln!("N-5 GDB started: {started}; initialize: {initialized:?}");
    let mut ran = Err("not tried".to_owned());
    if initialized.is_ok() {
        let launched = exchange(
            &mut server,
            "launch",
            json!({"program": session.program(), "args": session.redirections(),
                   "cwd": machine.tool_contest()}),
            "\"seq\"",
            Duration::from_secs(1),
        );
        let _ = launched;
        ran = exchange(
            &mut server,
            "configurationDone",
            json!({}),
            "\"exited\"",
            Duration::from_secs(30),
        );
        eprintln!("N-5 run to the end: {ran:?}");
    }
    // The extension passes the end on, and ends its debug session; GDB ends with the protocol.
    if ran.is_ok() {
        session.notice(
            1,
            EditorEvent::Exited {
                restarts: 0,
                exit_code: 0,
            },
        );
        session.notice(1, EditorEvent::Disconnecting);
        let ended = exchange(
            &mut server,
            "disconnect",
            json!({"restart": false}),
            "\"disconnect\"",
            Duration::from_secs(20),
        );
        eprintln!("N-5 disconnect: {ended:?}");
    } else {
        session.end();
    }
    // Whether the end of GDB reaches the editor: the other end closes once nothing has it open.
    let closed = until(
        "the end of the pipe or a limit",
        Duration::from_secs(30),
        || Some(readable(&server).is_none()),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while readable(&server).is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!(
        "N-5 the editor saw the end: {} (first look {closed})",
        readable(&server).is_none()
    );
    session.ended(1);
    let completion = session.completion();
    eprintln!(
        "N-5 session: {}; host: {}",
        completion.reason,
        std::fs::read_to_string(&errors).unwrap_or_default().trim()
    );
    assert_eq!(completion.reclaim, Reclaim::Reclaimed);
    if ran.is_ok() {
        assert_eq!(session.output(1, Stream::Stdout), "out plain 6\n");
    }
    // SAFETY: plain system call on an open handle.
    let finished = unsafe {
        windows_sys::Win32::System::Threading::WaitForSingleObject(host.as_raw_handle(), 30_000)
    };
    assert_eq!(finished, 0, "the host did not end");
}

/// A state directory that the tools cannot use is refused on the way of a real start, after GDB was
/// checked and before a session is made.
#[test]
#[ignore = "needs MSYS2's g++ and GDB and a built atc.exe; see the module"]
fn gdb_a_state_directory_that_the_tools_cannot_use_stops_the_start_before_a_session() {
    let _quiet = quiet();
    let machine = Machine::new();
    let base = machine.temp.path().join("状態");
    std::fs::create_dir(&base).unwrap();
    let handle = start_with(
        start_request(&machine.contest, "plain"),
        AdapterKind::Gdb,
        base.clone(),
        STATE,
        None,
    )
    .unwrap();
    let error = published(&handle).unwrap_err();
    assert!(
        matches!(&error, DebuggerError::Unsupported(message) if message.contains("ASCII")),
        "{error:?}"
    );
    let store = Store::open_at(&base, STATE).unwrap();
    assert!(store.sessions.names().unwrap().is_empty());
    assert!(store.requests.names().unwrap().is_empty());
}

// ---------------------------------------------------------------------------------------------
// The variables that GDB reads for the screen of atc.

#[path = "owner_windows_gdb_values_tests.rs"]
mod values;
