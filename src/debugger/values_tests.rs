use super::*;
use serde_json::json;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(30);

fn generation(number: u32) -> ExecutionGeneration {
    ExecutionGeneration(number)
}

fn visible() -> ValuesView {
    ValuesView {
        is_visible: true,
        size: ViewSize::of_area(60),
        ..ValuesView::default()
    }
}

/// `value` as the only variable of `main`.
fn values(value: serde_json::Value) -> serde_json::Value {
    json!({"tooDeep": false, "functions": [{"name": "main()", "main": true, "variables": [
        {"key": "main|0.0-10|a", "name": "a", "value": value}]}]})
}

fn number(number: u32) -> serde_json::Value {
    values(json!({"one": {"kind": "number", "text": number.to_string()}}))
}

/// A run whose pipes GDB opened, with what a test tells of it.
struct Fixture {
    store: Arc<ValueStore>,
    feed: Feed,
    start: Instant,
}

impl Fixture {
    fn new(view: ValuesView) -> Self {
        let store = Arc::new(ValueStore::default());
        let start = Instant::now();
        store.show(view, start);
        let feed = store.begin(generation(1), start);
        feed.admit();
        Self { store, feed, start }
    }

    fn at(&self, milliseconds: u64) -> Instant {
        self.start + Duration::from_millis(milliseconds)
    }

    fn take(&self, at: u64, message: serde_json::Value) -> Result<(), Broken> {
        self.feed
            .take(&serde_json::to_vec(&message).unwrap(), self.at(at))
    }

    /// The answer `value` for the stop and the view with these numbers.
    fn answer(&self, at: u64, stop: u64, view: u64, value: u32) {
        let message =
            json!({"values": {"of": {"stop": stop, "view": view}, "values": number(value)}});
        assert_eq!(self.take(at, message), Ok(()));
    }

    fn snapshot(&self) -> ValuesSnapshot {
        self.store.snapshot().unwrap()
    }

    /// The reading in short: the number that it has, and since when another one is awaited.
    fn reading(&self) -> (&'static str, Option<String>, Option<u128>) {
        let text = |values: &Values| match &values.functions[0].variables[0].value {
            Shown::One { text, .. } => text.clone(),
            other => panic!("{other:?}"),
        };
        match self.snapshot().reading {
            Reading::Nothing => ("nothing", None, None),
            Reading::Current(values) => ("current", Some(text(&values)), None),
            Reading::Awaited { since, last } => {
                let since = (since - self.start).as_millis();
                ("awaited", last.as_deref().map(text), Some(since))
            }
            Reading::Failed => ("failed", None, None),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What comes through the pipe.

fn read(message: &serde_json::Value) -> Result<Message, Broken> {
    Message::read(&serde_json::to_vec(message).unwrap())
}

fn shown(value: serde_json::Value) -> Result<Shown, Broken> {
    let message = json!({"values": {"of": {"stop": 1, "view": 1}, "values": values(value)}});
    let Message::Values(answer) = read(&message)? else {
        panic!("not an answer");
    };
    let mut functions = answer.values.functions;
    Ok(functions.remove(0).variables.remove(0).value)
}

#[test]
fn every_sort_of_value_is_read() {
    let texts = |texts: &[&str]| {
        texts
            .iter()
            .map(|text| text.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(json!("unsupported")), Ok(Shown::Unsupported));
    assert_eq!(shown(json!("unreadable")), Ok(Shown::Unreadable));
    assert_eq!(shown(json!("limitExceeded")), Ok(Shown::LimitExceeded));
    assert_eq!(
        shown(json!({"one": {"kind": "pair", "text": "(1, 'c')"}})),
        Ok(Shown::One {
            kind: Kind::Pair,
            text: "(1, 'c')".into()
        })
    );
    assert_eq!(
        shown(json!({"row": {"kind": "number", "length": 5, "first": 3, "cells": ["4", "5"]}})),
        Ok(Shown::Row {
            kind: Kind::Number,
            length: 5,
            first: 3,
            cells: texts(&["4", "5"])
        })
    );
    // An empty row, one that ends before the visible part, and one that cannot be read.
    let array = json!({"total": 9, "whole": false, "first": 4, "column": 2, "rows": [
        {"at": [1, 0], "content": {"length": 4, "cells": ["7", "8"]}},
        {"at": [1, 1], "content": {"length": 0, "cells": []}},
        {"at": [2, 0], "content": {"length": 1, "cells": []}},
        {"at": [2, 1], "content": null}]});
    let row = |indices: [u64; 2], content: Option<(u64, &[&str])>| Row {
        indices: indices.to_vec(),
        content: content.map(|(length, cells)| RowContent {
            length,
            cells: texts(cells),
        }),
    };
    assert_eq!(
        shown(json!({"table": {"kind": "bool", "array": array}})),
        Ok(Shown::Table {
            kind: Kind::Bool,
            array: Rows {
                total: 9,
                is_whole: false,
                first: 4,
                column: 2,
                rows: vec![
                    row([1, 0], Some((4, &["7", "8"]))),
                    row([1, 1], Some((0, &[]))),
                    row([2, 0], Some((1, &[]))),
                    row([2, 1], None),
                ],
            }
        })
    );
    let board = json!({"total": 1, "whole": true, "first": 0, "column": 1, "rows": [
        {"at": [0], "content": {"length": 4, "cells": ".#."}}]});
    let Ok(Shown::Board(board)) = shown(json!({"board": board})) else {
        panic!("no board");
    };
    assert_eq!(board.rows[0].content.as_ref().unwrap().cells, ".#.");
}

/// Whoever draws counts with the numbers, so none of them can point outside.
#[test]
fn numbers_that_do_not_fit_together_are_refused() {
    let row = |length: u64, first: u64, cells: usize| {
        shown(
            json!({"row": {"kind": "number", "length": length, "first": first,
                             "cells": vec!["1"; cells]}}),
        )
    };
    assert!(row(3, 1, 2).is_ok());
    assert!(row(0, 0, 0).is_ok());
    assert_eq!(row(3, 2, 2), Err(Broken));
    assert_eq!(row(3, 4, 0), Err(Broken));
    assert_eq!(row(u64::MAX, u64::MAX, 1), Err(Broken));

    let table = |total: u64, first: u64, column: u64, rows: serde_json::Value| {
        shown(json!({"table": {"kind": "number", "array": {
            "total": total, "whole": true, "first": first, "column": column, "rows": rows}}}))
    };
    let one = |at: &[u64], length: u64, cells: usize| json!({"at": at, "content": {"length": length, "cells": vec!["1"; cells]}});
    assert!(table(1, 0, 2, json!([one(&[0], 4, 2)])).is_ok());
    assert_eq!(table(0, 0, 0, json!([one(&[0], 4, 2)])), Err(Broken));
    assert_eq!(table(1, 0, 3, json!([one(&[0], 4, 2)])), Err(Broken));
    assert_eq!(table(1, 0, 0, json!([one(&[], 4, 2)])), Err(Broken));
    let uneven = json!([one(&[0], 1, 1), one(&[0, 1], 1, 1)]);
    assert_eq!(table(2, 0, 0, uneven), Err(Broken));

    let board = json!({"total": 1, "whole": true, "first": 0, "column": 0, "rows": [
        {"at": [0], "content": {"length": 2, "cells": "···"}}]});
    assert_eq!(shown(json!({"board": board})), Err(Broken));
}

#[test]
fn what_gdb_never_writes_is_refused() {
    for line in [
        "",
        "{",
        "null",
        "{}",
        r#"{"stopped": -1}"#,
        r#"{"stopped": 1.5}"#,
        r#"{"stopped": 1, "running": 1}"#,
        r#"{"started": 1}"#,
        r#"{"failed": {"stop": 1}}"#,
        r#"{"failed": {"stop": 1, "view": 1, "why": ""}}"#,
        r#"{"values": {"of": {"stop": 1, "view": 1}}}"#,
        "{\"stopped\": 1} {\"stopped\": 2}",
        "{\"stopped\": \"\u{1}\"}",
    ] {
        assert!(Message::read(line.as_bytes()).is_err(), "{line}");
    }
    assert!(Message::read(b"\xff").is_err());
    for value in [
        json!("other"),
        json!({"one": {"kind": "other", "text": "1"}}),
        json!({"one": {"kind": "number", "text": 1}}),
        json!({"one": {"kind": "number", "text": "1", "more": 1}}),
        json!({"row": {"kind": "number", "length": 1, "cells": []}}),
    ] {
        assert_eq!(shown(value.clone()), Err(Broken), "{value}");
    }
}

/// GDB writes them so already; nothing reaches the terminal if it did not.
#[test]
fn no_text_has_a_character_that_a_terminal_obeys() {
    let raw = "a\x1b[31m\n\u{7f}\u{9b}\u{202e}\u{2066}\u{feff}あ\\";
    let safe = r"a\x1b[31m\x0a\x7f\x9b\u{202e}\u{2066}\u{feff}あ\";
    let Ok(Shown::One { text, .. }) = shown(json!({"one": {"kind": "text", "text": raw}})) else {
        panic!("no value");
    };
    assert_eq!(text, safe);
    let row = json!({"row": {"kind": "text", "length": 1, "first": 0, "cells": [raw]}});
    let Ok(Shown::Row { cells, .. }) = shown(row) else {
        panic!("no row");
    };
    assert_eq!(cells, [safe]);
    // A board keeps its places.
    let board = json!({"total": 1, "whole": true, "first": 0, "column": 0, "rows": [
        {"at": [0], "content": {"length": 6, "cells": "# \x1b\tあ\u{202e}"}}]});
    let Ok(Shown::Board(board)) = shown(json!({"board": board})) else {
        panic!("no board");
    };
    assert_eq!(board.rows[0].content.as_ref().unwrap().cells, "# ····");

    let message = json!({"values": {"of": {"stop": 1, "view": 1}, "values": {
        "tooDeep": true, "functions": [{"name": "f<\x1b>", "main": false, "variables": [
            {"key": "k\x1b", "name": "v\x1b", "value": "unsupported"}]}]}}});
    let Ok(Message::Values(answer)) = read(&message) else {
        panic!("no answer");
    };
    assert!(answer.values.is_too_deep);
    let function = &answer.values.functions[0];
    assert_eq!(function.name, r"f<\x1b>");
    assert_eq!(function.variables[0].name, r"v\x1b");
    // The key is no text for the screen, and has to go back to GDB as it came.
    assert_eq!(function.variables[0].key, VariableKey::of("k\x1b"));
}

#[test]
fn lines_are_put_together_and_have_a_limit() {
    let mut lines = Lines::default();
    let mut found = Vec::new();
    let mut add = |lines: &mut Lines, bytes: &[u8]| {
        lines.add(bytes, |line| {
            found.push(line.to_vec());
            Ok(())
        })
    };
    for bytes in [&b"a"[..], b"b\ncd\n", b"", b"\ne", b"f\n", b"left"] {
        assert_eq!(add(&mut lines, bytes), Ok(()));
    }
    assert_eq!(found, [&b"ab"[..], b"cd", b"", b"ef"]);

    // The longest one that GDB writes, and one byte more, whose end has not come.
    let most = vec![b'x'; MAX_LINE - 1];
    let mut lines = Lines::default();
    let mut length = 0;
    let mut add = |lines: &mut Lines, bytes: &[u8]| {
        lines.add(bytes, |line| {
            length = line.len();
            Ok(())
        })
    };
    assert_eq!(add(&mut lines, &most), Ok(()));
    assert_eq!(add(&mut lines, b"\n"), Ok(()));
    assert_eq!(add(&mut lines, &most), Ok(()));
    assert_eq!(add(&mut lines, b"y"), Ok(()));
    assert_eq!(add(&mut lines, b"y"), Err(Broken));
    assert_eq!(length, MAX_LINE - 1);

    // Nothing after a line that is refused is looked at.
    let mut looked = 0;
    let refused = Lines::default().add(b"a\nb\n", |_| {
        looked += 1;
        Err(Broken)
    });
    assert_eq!((refused, looked), (Err(Broken), 1));
}

// ---------------------------------------------------------------------------------------------
// The store.

/// F10 again and again: what was shown stays, and is never the value of now, until the one of the
/// next stop comes.
#[test]
fn the_last_values_are_awaited_until_those_of_the_next_stop_come() {
    let run = Fixture::new(visible());
    assert_eq!(run.snapshot().status, ValuesStatus::Running);
    assert_eq!(run.reading(), ("awaited", None, Some(0)));
    run.take(10, json!({"stopped": 1})).unwrap();
    assert_eq!(run.snapshot().status, ValuesStatus::Stopped(run.at(10)));
    assert_eq!(run.reading(), ("awaited", None, Some(0)));
    assert!(!run.snapshot().is_answered);
    run.answer(12, 1, 1, 7);
    assert_eq!(run.reading(), ("current", Some("7".into()), None));
    assert!(run.snapshot().is_answered);

    run.take(20, json!({"running": 1})).unwrap();
    assert_eq!(run.snapshot().status, ValuesStatus::Running);
    assert_eq!(run.reading(), ("awaited", Some("7".into()), Some(20)));
    run.take(30, json!({"stopped": 2})).unwrap();
    // Going on again without an answer does not begin the time anew.
    run.take(40, json!({"running": 2})).unwrap();
    run.take(50, json!({"stopped": 3})).unwrap();
    assert_eq!(run.reading(), ("awaited", Some("7".into()), Some(20)));
    // An answer for a stop before.
    run.answer(51, 2, 1, 8);
    assert_eq!(run.reading(), ("awaited", Some("7".into()), Some(20)));
    run.answer(52, 3, 1, 9);
    assert_eq!(run.reading(), ("current", Some("9".into()), None));

    // GDB leaves out what atc did not take in time: here a "running" and a whole stop.
    run.take(60, json!({"stopped": 5})).unwrap();
    assert_eq!(run.reading(), ("awaited", Some("9".into()), Some(60)));
    run.take(61, json!({"running": 6})).unwrap();
    assert_eq!(run.reading(), ("awaited", Some("9".into()), Some(60)));
    run.answer(62, 6, 1, 10);
    assert_eq!(run.reading().0, "awaited");

    run.take(70, json!({"stopped": 7})).unwrap();
    run.take(71, json!({"failed": {"stop": 7, "view": 1}}))
        .unwrap();
    assert_eq!(run.reading(), ("failed", None, None));
    // What could not be read is not shown again at the next stop.
    run.take(80, json!({"running": 7})).unwrap();
    assert_eq!(run.reading(), ("awaited", None, Some(80)));

    run.take(90, json!({"exited": 7})).unwrap();
    assert_eq!(run.snapshot().status, ValuesStatus::Exited);
    assert_eq!(run.reading().0, "nothing");
    // The end of the pipe after that is no failure.
    run.feed.fail();
    assert_eq!(run.snapshot().status, ValuesStatus::Exited);
}

/// Scrolling at one stop: only the answer to the last question counts.
#[test]
fn only_the_newest_view_gets_an_answer() {
    let run = Fixture::new(visible());
    run.take(10, json!({"stopped": 1})).unwrap();
    run.answer(11, 1, 1, 1);
    let before = run.snapshot().revision;
    for row in 1..=3 {
        let position = Position { row, column: 0 };
        let positions = [(VariableKey::of("a"), position)].into();
        let view = ValuesView {
            positions,
            ..visible()
        };
        run.store.show(view.clone(), run.at(20));
        // The same once more asks for nothing.
        run.store.show(view, run.at(21));
    }
    // What is there stays as it is: every array says itself where it begins.
    assert_eq!(run.reading(), ("current", Some("1".into()), None));
    assert!(!run.snapshot().is_answered);
    for (view, value) in [(1, 11), (2, 12), (3, 13), (5, 15)] {
        run.answer(22, 1, view, value);
        run.take(22, json!({"failed": {"stop": 1, "view": view}}))
            .unwrap();
    }
    assert_eq!(run.reading(), ("current", Some("1".into()), None));
    assert_eq!(run.snapshot().revision, before);
    run.answer(23, 1, 4, 14);
    assert_eq!(run.reading(), ("current", Some("14".into()), None));
    assert!(run.snapshot().is_answered && run.snapshot().revision > before);
    // It may come again: the user changed a variable.
    run.answer(24, 1, 4, 15);
    assert_eq!(run.reading(), ("current", Some("15".into()), None));
    // Not after the program went on.
    run.take(30, json!({"running": 1})).unwrap();
    run.answer(31, 1, 4, 16);
    assert_eq!(run.reading(), ("awaited", Some("15".into()), Some(30)));
}

#[test]
fn hidden_variables_are_awaited_from_when_they_are_visible_again() {
    let run = Fixture::new(ValuesView::default());
    assert_eq!(run.reading().0, "nothing");
    run.take(10, json!({"stopped": 1})).unwrap();
    assert_eq!(run.reading().0, "nothing");
    run.store.show(visible(), run.at(500));
    assert_eq!(run.reading(), ("awaited", None, Some(500)));
    run.answer(501, 1, 1, 1);
    // Hidden and shown at the same stop: they are those of now.
    run.store.show(ValuesView::default(), run.at(600));
    run.store.show(visible(), run.at(610));
    assert_eq!(run.reading(), ("current", Some("1".into()), None));
    // Hidden, and the program goes on: they are gone.
    run.store.show(ValuesView::default(), run.at(620));
    run.take(630, json!({"running": 1})).unwrap();
    assert_eq!(run.reading().0, "nothing");
    run.store.show(visible(), run.at(640));
    assert_eq!(run.reading(), ("awaited", None, Some(640)));
    // Hidden while they are awaited.
    run.store.show(ValuesView::default(), run.at(650));
    assert_eq!(run.reading().0, "nothing");
}

/// `V` again and again, while the program steps and GDB still answers what was asked for before.
#[test]
fn quick_switching_leaves_only_the_answer_for_now() {
    let run = Fixture::new(visible());
    run.take(0, json!({"stopped": 1})).unwrap();
    run.answer(1, 1, 1, 1);
    assert_eq!(run.reading(), ("current", Some("1".into()), None));
    let mut view = 1;
    for stop in 2..20 {
        let at = stop * 10;
        run.store.show(ValuesView::default(), run.at(at));
        run.take(at + 1, json!({"running": stop - 1})).unwrap();
        run.take(at + 2, json!({"stopped": stop})).unwrap();
        run.store.show(visible(), run.at(at + 3));
        run.store.show(ValuesView::default(), run.at(at + 4));
        run.store.show(visible(), run.at(at + 5));
        view += 4;
        // Nothing of the stop before, and since when they are awaited is known.
        let awaited = ("awaited", None, Some(u128::from(at + 5)));
        assert_eq!(run.reading(), awaited);
        // Late answers: for the stop before, and for the view between the two quick presses.
        run.answer(at + 6, stop - 1, view, 1000);
        run.answer(at + 6, stop, view - 2, 1000);
        assert_eq!(run.reading(), awaited);
        run.answer(at + 7, stop, view, u32::try_from(stop).unwrap());
        let now = Some(stop.to_string());
        assert_eq!(run.reading(), ("current", now, None));
    }
}

#[test]
fn stops_whose_numbers_go_back_end_the_variables() {
    for (first, then) in [
        (json!({"stopped": 3}), json!({"stopped": 3})),
        (json!({"stopped": 3}), json!({"stopped": 2})),
        (json!({"stopped": 3}), json!({"running": 2})),
        (json!({"stopped": 3}), json!({"exited": 2})),
    ] {
        let run = Fixture::new(visible());
        run.take(1, first).unwrap();
        run.answer(2, 3, 1, 1);
        assert_eq!(run.take(3, then), Err(Broken));
        // Whoever reads the pipe says so.
        run.feed.fail();
        assert_eq!(run.snapshot().status, ValuesStatus::Unavailable);
        assert_eq!(run.reading().0, "nothing");
    }
}

#[test]
fn a_run_takes_nothing_from_the_one_before() {
    let run = Fixture::new(visible());
    run.take(1, json!({"stopped": 1})).unwrap();
    run.answer(2, 1, 1, 1);
    let next = run.store.begin(generation(2), run.at(10));
    let snapshot = run.snapshot();
    assert_eq!(snapshot.generation, generation(2));
    assert_eq!(snapshot.status, ValuesStatus::Connecting);
    assert_eq!(run.reading(), ("awaited", None, Some(10)));
    // The pipes of the first one may still be there.
    run.take(11, json!({"stopped": 2})).unwrap();
    run.answer(12, 2, 1, 2);
    run.feed.admit();
    run.feed.fail();
    run.feed.end();
    assert_eq!(run.snapshot().revision, snapshot.revision);
    assert!(run.feed.next_view(None).is_none() && !run.feed.wait_until_admitted());
    next.end();
    assert!(run.store.snapshot().is_none());
    next.admit();
    next.fail();
    assert!(run.store.snapshot().is_none());

    run.store.begin_without(generation(3), run.at(20));
    let snapshot = run.snapshot();
    assert_eq!(snapshot.status, ValuesStatus::Unavailable);
    assert_eq!(snapshot.reading, Reading::Nothing);
    run.store.show(ValuesView::default(), run.at(21));
    run.store.show(visible(), run.at(22));
    assert_eq!(run.snapshot().reading, Reading::Nothing);
}

fn on_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(work()));
    receiver
}

/// GDB always gets one view, also one that was there before the run and one in which nothing is
/// visible, and then only what is new.
#[test]
fn the_view_is_sent_once_and_then_when_it_changes() {
    let store = Arc::new(ValueStore::default());
    let now = Instant::now();
    let feed = store.begin(generation(1), now);
    let (number, line) = feed.next_view(None).unwrap();
    assert_eq!(number, 0);
    assert!(line.ends_with(b"\n"));
    let hidden = serde_json::from_slice::<serde_json::Value>(&line).unwrap();
    assert_eq!(
        (&hidden["view"], &hidden["visible"]),
        (&json!(0), &json!(false))
    );

    let waiting = feed.clone();
    let next = on_thread(move || waiting.next_view(Some(0)));
    assert!(next.recv_timeout(Duration::from_millis(50)).is_err());
    store.show(
        ValuesView {
            is_visible: true,
            selected: Some(VariableKey::of("main|0.0-10|\"g\"")),
            positions: [(VariableKey::of("a"), Position { row: 2, column: 5 })].into(),
            size: ViewSize::of_area(90),
        },
        now,
    );
    let (number, line) = next.recv_timeout(LIMIT).unwrap().unwrap();
    assert_eq!(number, 1);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&line).unwrap(),
        json!({"view": 1, "visible": true, "selected": "main|0.0-10|\"g\"",
               "positions": {"a": [2, 5]}, "rows": 10, "columns": 31, "board": 90, "text": 90})
    );

    // A new run gets it as well, and whoever waits for the one before ends.
    let waiting = feed.clone();
    let ended = on_thread(move || waiting.next_view(Some(1)));
    let second = store.begin(generation(2), now);
    assert!(ended.recv_timeout(LIMIT).unwrap().is_none());
    assert_eq!(second.next_view(None).unwrap().0, 1);
    let waiting = second.clone();
    let admitted = on_thread(move || waiting.wait_until_admitted());
    assert!(admitted.recv_timeout(Duration::from_millis(50)).is_err());
    second.admit();
    assert!(admitted.recv_timeout(LIMIT).unwrap());
    let waiting = second.clone();
    let ended = on_thread(move || waiting.next_view(Some(1)));
    second.fail();
    assert!(ended.recv_timeout(LIMIT).unwrap().is_none());
}

#[test]
fn an_area_of_any_width_asks_for_no_more_than_it_can_show() {
    let size = |width| {
        let size = ViewSize::of_area(width);
        (size.rows, size.columns, size.width)
    };
    assert_eq!(size(0), (10, 1, 0));
    assert_eq!(size(60), (10, 21, 60));
    assert_eq!(size(u16::MAX), (10, 200, u16::MAX));
}
