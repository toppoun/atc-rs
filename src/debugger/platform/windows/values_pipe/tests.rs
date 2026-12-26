use super::*;
use crate::debugger::platform::windows::access;
use crate::debugger::values::{
    Position, Reading, ValueStore, ValuesStatus, ValuesView, VariableKey, ViewSize,
};
use std::fs::{File, OpenOptions};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::time::Duration;
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY};

const LIMIT: Duration = Duration::from_secs(30);

/// One run of a session, with this process at both ends of its pipes.
struct Fixture {
    names: Names,
    store: Arc<ValueStore>,
    pipes: Option<ValuesPipes>,
}

impl Fixture {
    fn new() -> Self {
        let names = Names::new(&SessionId::random().unwrap(), ExecutionGeneration(1));
        let store = Arc::new(ValueStore::default());
        let feed = store.begin(ExecutionGeneration(1), Instant::now());
        let pipes = Some(ValuesPipes::create(&names, feed).unwrap());
        Self {
            names,
            store,
            pipes,
        }
    }

    /// What GDB opens: the end that reads the view, and the one that writes the values.
    fn open(&self) -> (File, File) {
        (
            File::open(&self.names.view).unwrap(),
            writer(&self.names.values).unwrap(),
        )
    }

    /// Lets `is_known` decide once both pipes are open. Returns how often it was asked.
    fn check(&mut self, is_known: bool) -> usize {
        let asked = std::cell::Cell::new(0);
        self.until("the check", |fixture| {
            fixture.pipes.as_mut().unwrap().check(|client, at| {
                asked.set(asked.get() + 1);
                let client = client.unwrap();
                assert_eq!(client.id().pid, std::process::id() as i32);
                assert!(client.started_by(at));
                is_known
            });
            asked.get() > 0
        });
        asked.get()
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            assert!(started.elapsed() < LIMIT, "{what} did not come");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn status(&self) -> ValuesStatus {
        self.store.snapshot().unwrap().status
    }

    fn until_unavailable(&mut self) {
        self.until("the end of the variables", |fixture| {
            fixture.status() == ValuesStatus::Unavailable
        });
        assert_eq!(self.store.snapshot().unwrap().reading, Reading::Nothing);
    }

    /// Ends the pipes, which has to be quick, and then the threads end by themselves.
    fn end(&mut self) {
        let started = Instant::now();
        drop(self.pipes.take());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(self.store.snapshot().is_none());
        self.until("the end of the threads", |fixture| {
            let names = [&fixture.names.view, &fixture.names.values];
            names.iter().all(|name| {
                code(OpenOptions::new().read(true).open(name)) == Some(ERROR_FILE_NOT_FOUND)
            })
        });
    }
}

fn writer(name: &str) -> io::Result<File> {
    OpenOptions::new().write(true).open(name)
}

fn code(result: io::Result<File>) -> Option<u32> {
    u32::try_from(result.err()?.raw_os_error()?).ok()
}

fn visible() -> ValuesView {
    ValuesView {
        is_visible: true,
        size: ViewSize::of_area(60),
        ..ValuesView::default()
    }
}

#[test]
fn the_names_are_those_of_the_run() {
    let session = SessionId::random().unwrap();
    let names = Names::new(&session, ExecutionGeneration(7));
    assert_eq!(
        [names.view, names.values],
        [
            format!(r"\\.\pipe\atc-debugger-{session}-7-view"),
            format!(r"\\.\pipe\atc-debugger-{session}-7-values"),
        ]
    );
}

#[test]
fn the_view_goes_out_and_the_values_come_in_once_both_ends_are_known() {
    let mut run = Fixture::new();
    run.store.show(visible(), Instant::now());
    let (view, mut values) = run.open();
    values.write_all(b"{\"stopped\":1}\n").unwrap();
    let mut view = BufReader::new(view);
    let (sender, lines) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        while view.read_line(&mut line).is_ok_and(|length| length > 0) {
            sender.send(std::mem::take(&mut line)).unwrap();
        }
    });
    // Nothing is told to anybody, and nothing is believed, before the owner has looked.
    std::thread::sleep(Duration::from_millis(50));
    assert!(lines.try_recv().is_err());
    assert_eq!(run.status(), ValuesStatus::Connecting);

    assert_eq!(run.check(true), 2);
    run.until("the stop", |run| {
        matches!(run.status(), ValuesStatus::Stopped(_))
    });
    assert!(lines.recv_timeout(LIMIT).unwrap().contains("\"view\":1,"));
    values
        .write_all(b"{\"values\":{\"of\":{\"stop\":1,\"view\":1},\"val")
        .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert!(!run.store.snapshot().unwrap().is_answered);
    values
        .write_all(b"ues\":{\"tooDeep\":false,\"functions\":[]}}}\n")
        .unwrap();
    run.until("the values", |run| {
        run.store.snapshot().unwrap().is_answered
    });

    let selected = Some(VariableKey::of("a"));
    run.store.show(
        ValuesView {
            selected,
            ..visible()
        },
        Instant::now(),
    );
    assert!(lines.recv_timeout(LIMIT).unwrap().contains("\"view\":2,"));
    // Once is enough.
    run.pipes.as_mut().unwrap().check(|_, _| panic!("again"));
    // GDB still has its ends open.
    run.end();
    reader.join().unwrap();
    assert!(values.write_all(b"late").is_err());
}

#[test]
fn nobody_who_comes_keeps_nothing_waiting() {
    let mut run = Fixture::new();
    run.store.show(visible(), Instant::now());
    std::thread::sleep(Duration::from_millis(30));
    let pipes = run.pipes.as_mut().unwrap();
    pipes.check(|_, _| panic!("nobody is there"));
    assert_eq!(run.status(), ValuesStatus::Connecting);
    run.end();

    // Only one of the two, before and after the owner looked.
    for is_view in [true, false] {
        let mut run = Fixture::new();
        let other = if is_view {
            File::open(&run.names.view)
        } else {
            writer(&run.names.values)
        };
        std::thread::sleep(Duration::from_millis(30));
        let pipes = run.pipes.as_mut().unwrap();
        pipes.check(|_, _| panic!("the other one is missing"));
        assert_eq!(run.status(), ValuesStatus::Connecting);
        run.end();
        drop(other);
    }
}

#[test]
fn somebody_else_hears_nothing_and_is_not_believed() {
    let mut run = Fixture::new();
    run.store.show(visible(), Instant::now());
    let (mut view, mut values) = run.open();
    values.write_all(b"{\"stopped\":1}\n").unwrap();
    assert_eq!(run.check(false), 1);
    run.until_unavailable();
    let mut heard = Vec::new();
    let _ = view.read_to_end(&mut heard);
    assert_eq!(heard, b"");
    run.until("the end of the pipe", |_| values.write_all(b"\n").is_err());
    assert_eq!(run.status(), ValuesStatus::Unavailable);
    run.end();
}

#[test]
fn what_gdb_never_sends_ends_the_variables_of_the_run() {
    let long = vec![b' '; crate::debugger::values::MAX_LINE + 1];
    // The last one ends in the middle of a line.
    for (bytes, is_closed) in [
        (&b"nothing\n"[..], false),
        (b"{\"stopped\":1}\n{\"stopped\":1}\n", false),
        (&long, false),
        (b"{\"stopped\":1}\n{\"stop", true),
    ] {
        let mut run = Fixture::new();
        run.store.show(visible(), Instant::now());
        let (view, mut values) = run.open();
        run.check(true);
        // atc may close it before everything is written.
        let _ = values.write_all(bytes);
        let values = (!is_closed).then_some(values);
        run.until_unavailable();
        run.end();
        drop((view, values));
    }

    // The program ended, and then GDB closed its ends. That is as it should be.
    let mut run = Fixture::new();
    let (view, mut values) = run.open();
    run.check(true);
    values.write_all(b"{\"exited\":0}\n").unwrap();
    run.until("the end", |run| run.status() == ValuesStatus::Exited);
    drop((view, values));
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(run.status(), ValuesStatus::Exited);
    run.end();
}

/// GDB reads no more, with more on its way than a pipe holds.
#[test]
fn a_view_that_nobody_reads_holds_up_nothing() {
    let mut run = Fixture::new();
    let (view, values) = run.open();
    run.check(true);
    for round in 0..50 {
        let positions = (0..5000).map(|index| {
            let position = Position {
                row: round,
                column: index,
            };
            (VariableKey::of(&format!("variable {index}")), position)
        });
        let view = ValuesView {
            positions: positions.collect(),
            ..visible()
        };
        run.store.show(view, Instant::now());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(run.status(), ValuesStatus::Running);
    run.end();
    drop((view, values));
}

#[test]
fn pipes_are_private_to_the_user_and_to_one_process_and_one_run() {
    let mut run = Fixture::new();
    for (name, can_read) in [(&run.names.view, true), (&run.names.values, false)] {
        // Not in the wrong direction, and not by way of the network.
        let wrong = if can_read {
            writer(name)
        } else {
            File::open(name)
        };
        assert_eq!(code(wrong), Some(ERROR_ACCESS_DENIED));
        let remote = name.replacen(r"\\.\", r"\\localhost\", 1);
        let remote = OpenOptions::new()
            .read(can_read)
            .write(!can_read)
            .open(remote);
        assert!(remote.is_err());
    }
    let (view, values) = run.open();
    access::assert_only_this_user(&view, 0x001F_01FF);
    access::assert_only_this_user(&values, 0x001F_01FF);
    assert_eq!(code(File::open(&run.names.view)), Some(ERROR_PIPE_BUSY));
    assert_eq!(code(writer(&run.names.values)), Some(ERROR_PIPE_BUSY));

    // Names that are taken are refused, and the first pipe of the refused pair is gone again.
    let store = Arc::new(ValueStore::default());
    let feed = || store.begin(ExecutionGeneration(1), Instant::now());
    let error = ValuesPipes::create(&run.names, feed()).unwrap_err();
    assert!(error.to_string().contains(&run.names.view), "{error}");
    let half = Names {
        view: format!("{}-other", run.names.view),
        values: run.names.values.clone(),
    };
    let error = ValuesPipes::create(&half, feed()).unwrap_err();
    assert!(error.to_string().contains(&half.values), "{error}");
    assert_eq!(code(File::open(&half.view)), Some(ERROR_FILE_NOT_FOUND));

    run.check(true);
    run.end();
    drop((view, values));
}
