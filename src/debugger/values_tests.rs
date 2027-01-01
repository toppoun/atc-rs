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
    json!({"tooDeep": false, "functions": [{
        "key": "main", "name": "main()", "main": true, "folded": null,
        "variables": [{"key": "main|0|a", "block": "0-10", "name": "a", "value": value}]}]})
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
            cells: texts(&["4", "5"]),
            missing: None
        })
    );
    // An empty row, one that ends before the visible part, and one that cannot be read.
    let array = json!({"total": 9, "whole": false, "first": 4,
        "longest": 5, "column": 2, "columns": 3, "rows": [
        {"at": [1, 0], "content": {"length": 4, "cells": ["7", "8"]}},
        {"at": [1, 1], "content": {"length": 0, "cells": []}},
        {"at": [2, 0], "content": {"length": 1, "cells": []}},
        {"at": [2, 1], "content": null}]});
    let row = |indices: [u64; 2], content: Option<(u64, &[&str])>| Row {
        indices: indices.map(Index::Number).to_vec(),
        content: content.map(|(length, cells)| RowContent {
            length,
            cells: texts(cells),
        }),
        missing: None,
    };
    assert_eq!(
        shown(json!({"table": {"kind": "bool", "array": array}})),
        Ok(Shown::Table {
            kind: Kind::Bool,
            array: Rows {
                total: 9,
                is_whole: false,
                first: 4,
                longest: 5,
                column: 2,
                columns: 3,
                rows: vec![
                    row([1, 0], Some((4, &["7", "8"]))),
                    row([1, 1], Some((0, &[]))),
                    row([2, 0], Some((1, &[]))),
                    row([2, 1], None),
                ],
            }
        })
    );
    let board = json!({"total": 1, "whole": true, "first": 0,
        "longest": 4, "column": 1, "columns": 3, "rows": [
        {"at": [0], "content": {"length": 4, "cells": ".#."}}]});
    let Ok(Shown::Board(board)) = shown(json!({"board": board})) else {
        panic!("no board");
    };
    assert_eq!(board.rows[0].content.as_ref().unwrap().cells, ".#.");
    // Folded: a row, one whose rows have as many elements, and one where they differ.
    for (lengths, expected) in [
        (json!([200]), vec![Some(200)]),
        (json!([3, 4]), vec![Some(3), Some(4)]),
        (json!([3, null]), vec![Some(3), None]),
    ] {
        assert_eq!(
            shown(json!({"folded": lengths})),
            Ok(Shown::Folded(expected))
        );
    }
    let message = json!({"values": {"of": {"stop": 1, "view": 1}, "values": {
        "tooDeep": false, "functions": [{
            "key": "f", "name": "f()", "main": false, "folded": 7, "variables": []}]}}});
    let Ok(Message::Values(answer)) = read(&message) else {
        panic!("no answer");
    };
    assert_eq!(answer.values.functions[0].folded, Some(7));
}

/// `value` with what it tells of itself.
fn marks(marks: serde_json::Value) -> Result<Marks, Broken> {
    let mut values = values(json!("unsupported"));
    values["functions"][0]["variables"][0]["marks"] = marks;
    let message = json!({"values": {"of": {"stop": 1, "view": 1}, "values": values}});
    let Message::Values(answer) = read(&message)? else {
        panic!("not an answer");
    };
    Ok(answer.values.functions[0].variables[0].marks)
}

/// Characters without anything between them, and what an array is besides its elements.
#[test]
fn lines_and_marks_are_read() {
    let line = |length: u64, first: u64, text: &str| {
        shown(json!({"line": {"length": length, "first": first, "text": text}}))
    };
    let read = |length, first, text: &str| {
        Ok(Shown::Line {
            length,
            first,
            text: text.into(),
        })
    };
    assert_eq!(line(8, 0, "abc·····"), read(8, 0, "abc·····"));
    assert_eq!(line(1000, 940, "0101"), read(1000, 940, "0101"));
    assert_eq!(line(0, 0, ""), read(0, 0, ""));
    // Each character keeps its place, and none reaches the terminal that it obeys.
    assert_eq!(line(6, 1, "\u{1b}\tあ\u{202e}"), read(6, 1, "····"));
    assert_eq!(line(3, 2, "ab"), Err(Broken));
    assert_eq!(line(3, 4, ""), Err(Broken));
    assert_eq!(line(u64::MAX, u64::MAX, "a"), Err(Broken));
    assert!(shown(json!({"line": {"length": 1, "first": 0}})).is_err());

    // Those that are not there do not count, and neither do all of them.
    let none = Marks::default();
    assert_eq!(marks(json!({})), Ok(none));
    for (name, expected) in [
        (
            "heap",
            Marks {
                is_heap: true,
                ..none
            },
        ),
        (
            "bits",
            Marks {
                is_bits: true,
                ..none
            },
        ),
        (
            "stackedRows",
            Marks {
                has_stacked_rows: true,
                ..none
            },
        ),
        (
            "stackedColumns",
            Marks {
                has_stacked_columns: true,
                ..none
            },
        ),
    ] {
        assert_eq!(marks(json!({ name: true })), Ok(expected), "{name}");
    }
    for wrong in [json!({"other": true}), json!({"heap": 1}), json!(null)] {
        assert_eq!(marks(wrong), Err(Broken));
    }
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
            "total": total, "whole": true, "first": first,
            "longest": 4, "column": column, "columns": 2, "rows": rows}}}))
    };
    let one = |at: &[u64], length: u64, cells: usize| json!({"at": at, "content": {"length": length, "cells": vec!["1"; cells]}});
    assert!(table(1, 0, 2, json!([one(&[0], 4, 2)])).is_ok());
    assert_eq!(table(0, 0, 0, json!([one(&[0], 4, 2)])), Err(Broken));
    assert_eq!(table(1, 0, 3, json!([one(&[0], 4, 2)])), Err(Broken));
    assert_eq!(table(1, 0, 0, json!([one(&[], 4, 2)])), Err(Broken));
    let uneven = json!([one(&[0], 1, 1), one(&[0, 1], 1, 1)]);
    assert_eq!(table(2, 0, 0, uneven), Err(Broken));
    // Every row has all that it can have of the part that was read, and none is longer than the
    // longest one.
    assert!(table(1, 0, 0, json!([one(&[0], 1, 1)])).is_ok());
    for (length, cells) in [(1, 0), (3, 1), (3, 3), (5, 2)] {
        assert_eq!(
            table(1, 0, 0, json!([one(&[0], length, cells)])),
            Err(Broken)
        );
    }
    // An array has no rows if it is empty, and only then.
    assert!(table(0, 0, 0, json!([])).is_ok());
    assert_eq!(table(1, 0, 0, json!([])), Err(Broken));

    let board = json!({"total": 1, "whole": true, "first": 0,
        "longest": 2, "column": 0, "columns": 2, "rows": [
        {"at": [0], "content": {"length": 2, "cells": "···"}}]});
    assert_eq!(shown(json!({"board": board})), Err(Broken));

    for lengths in [json!([]), json!([null]), json!([1, 2, 3])] {
        assert_eq!(shown(json!({"folded": lengths})), Err(Broken));
    }
    // A function that is folded has nothing in it.
    let mut both = values(json!("unsupported"));
    both["functions"][0]["folded"] = json!(1);
    let both = json!({"values": {"of": {"stop": 1, "view": 1}, "values": both}});
    assert!(read(&both).is_err());
}

/// A whole value, an array on one line, and a row, each with the reason. Nothing that has a reason has
/// values as well.
#[test]
fn what_is_missing_says_why() {
    for (told, space) in [("one", Space::One), ("array", Space::Array)] {
        assert_eq!(shown(json!({"coming": told})), Ok(Shown::Coming(space)));
    }
    let reasons = [
        ("coming", Missing::Coming),
        ("limitExceeded", Missing::LimitExceeded),
    ];
    let row = |cells: serde_json::Value, missing: &str| {
        shown(
            json!({"row": {"kind": "number", "length": 9, "first": 0, "cells": cells,
                             "missing": missing}}),
        )
    };
    let table = |row: serde_json::Value| {
        let array = json!({"total": 1, "whole": true, "first": 0, "longest": 1, "column": 0,
                           "columns": 1, "rows": [row]});
        let Shown::Table { mut array, .. } =
            shown(json!({"table": {"kind": "number", "array": array}}))?
        else {
            panic!("no table");
        };
        Ok(array.rows.remove(0))
    };
    let content = json!({"length": 1, "cells": ["7"]});
    for (told, missing) in reasons {
        let Ok(Shown::Row { missing: why, .. }) = row(json!([]), told) else {
            panic!("no row");
        };
        assert_eq!(why, Some(missing));
        assert_eq!(row(json!(["7"]), told), Err(Broken));
        let found = table(json!({"at": [0], "content": null, "missing": told})).unwrap();
        assert_eq!((found.content, found.missing), (None, Some(missing)));
        let both = json!({"at": [0], "content": content, "missing": told});
        assert_eq!(table(both), Err(Broken));
    }
    for wrong in ["unreadable", "one", ""] {
        assert_eq!(row(json!([]), wrong), Err(Broken), "{wrong}");
        assert_eq!(shown(json!({"coming": wrong.repeat(2)})), Err(Broken));
    }
    // These are only for what atc knows itself.
    for space in [json!("width"), json!({"width": 3}), json!({"rows": 3})] {
        assert_eq!(shown(json!({"coming": space})), Err(Broken));
    }

    // What stands before a row: a number, a key, or nothing.
    let indices = |at: serde_json::Value| table(json!({"at": at, "content": content}));
    let long = "x".repeat(MAX_KEY);
    let found = indices(json!([3, "\"a\"", null, long, ""]))
        .unwrap()
        .indices;
    let key = |text: &str| Index::Key(text.into());
    let expected = [
        Index::Number(3),
        key("\"a\""),
        Index::Nothing(()),
        key(&long),
        key(""),
    ];
    assert_eq!(found, expected);
    let texts = found.iter().map(Index::to_string).collect::<Vec<_>>();
    assert_eq!(texts, ["3", "\"a\"", "", &long, ""]);
    for wrong in [
        json!([-1]),
        json!([1.5]),
        json!([[1]]),
        json!(["x".repeat(MAX_KEY + 1)]),
    ] {
        assert_eq!(indices(wrong.clone()), Err(Broken), "{wrong}");
    }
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
        json!({"folded": [-1]}),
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
    let board = json!({"total": 1, "whole": true, "first": 0,
        "longest": 6, "column": 0, "columns": 6, "rows": [
        {"at": [0], "content": {"length": 6, "cells": "# \x1b\tあ\u{202e}"}}]});
    let Ok(Shown::Board(board)) = shown(json!({"board": board})) else {
        panic!("no board");
    };
    assert_eq!(board.rows[0].content.as_ref().unwrap().cells, "# ····");
    // A key stands before its row as any other value.
    let rows = json!([{"at": ["a\x1b[31m\n"], "content": {"length": 1, "cells": "#"}}]);
    let array = json!({"total": 1, "whole": true, "first": 0, "longest": 1, "column": 0,
                       "columns": 1, "rows": rows});
    for value in [
        json!({"board": array}),
        json!({"table": {"kind": "text", "array": {
            "total": 1, "whole": true, "first": 0, "longest": 1, "column": 0, "columns": 1,
            "rows": [{"at": ["a\x1b[31m\n"], "content": null}]}}}),
    ] {
        let indices = match shown(value) {
            Ok(Shown::Board(array)) => array.rows[0].indices.clone(),
            Ok(Shown::Table { array, .. }) => array.rows[0].indices.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(indices, [Index::Key(r"a\x1b[31m\x0a".into())]);
    }

    let message = json!({"values": {"of": {"stop": 1, "view": 1}, "values": {
        "tooDeep": true, "functions": [{
            "key": "f\x1b", "name": "f<\x1b>", "main": false, "folded": null, "variables": [
            {"key": "k\x1b", "block": "0-10", "name": "v\x1b", "value": "unsupported"}]}]}}});
    let Ok(Message::Values(answer)) = read(&message) else {
        panic!("no answer");
    };
    assert!(answer.values.is_too_deep);
    let function = &answer.values.functions[0];
    assert_eq!(function.name, r"f<\x1b>");
    assert_eq!(function.variables[0].name, r"v\x1b");
    // The keys are no text for the screen, and have to go back to GDB as they came.
    assert_eq!(function.variables[0].key, VariableKey::of("k\x1b"));
    assert_eq!(function.key, FunctionKey::of("f\x1b"));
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

/// Scrolling at one stop: what comes meanwhile counts as well, but never one after a newer one, and
/// none for a view that nobody asked for.
#[test]
fn an_answer_counts_unless_it_is_older_than_the_last_one() {
    let run = Fixture::new(visible());
    run.take(10, json!({"stopped": 1})).unwrap();
    run.answer(11, 1, 1, 1);
    let of = |stop, view| Some(Question { stop, view });
    assert_eq!(run.snapshot().answer_to, of(1, 1));
    for row in 1..=3 {
        let part = ArrayPart {
            row,
            ..ArrayPart::default()
        };
        let view = ValuesView {
            parts: [(VariableKey::of("a"), part)].into(),
            ..visible()
        };
        assert_eq!(run.store.show(view.clone(), run.at(20)), row + 1);
        // The same once more asks for nothing.
        assert_eq!(run.store.show(view, run.at(21)), row + 1);
    }
    // What is there stays as it is: every array says itself where it begins.
    assert_eq!(run.reading(), ("current", Some("1".into()), None));
    assert!(!run.snapshot().is_answered);
    // For the view before the last one, and then an older one, one of another stop, and one with a
    // number that no view has.
    run.answer(22, 1, 3, 13);
    let before = run.snapshot();
    assert_eq!(run.reading(), ("current", Some("13".into()), None));
    assert_eq!((before.answer_to, before.is_answered), (of(1, 3), false));
    for (stop, view) in [(1, 1), (1, 2), (0, 4), (2, 4), (1, 5), (1, u64::MAX)] {
        run.answer(23, stop, view, 99);
        run.take(23, json!({"failed": {"stop": stop, "view": view}}))
            .unwrap();
    }
    assert_eq!(run.reading(), ("current", Some("13".into()), None));
    assert_eq!(run.snapshot().revision, before.revision);
    run.answer(24, 1, 4, 14);
    assert_eq!(run.reading(), ("current", Some("14".into()), None));
    assert!(run.snapshot().is_answered && run.snapshot().revision > before.revision);
    // It may come again: the user changed a variable.
    run.answer(25, 1, 4, 15);
    assert_eq!(run.reading(), ("current", Some("15".into()), None));
    // Not after the program went on.
    run.take(30, json!({"running": 1})).unwrap();
    run.answer(31, 1, 4, 16);
    assert_eq!(run.reading(), ("awaited", Some("15".into()), Some(30)));
    // It still tells what those were the answer to.
    assert_eq!(run.snapshot().answer_to, of(1, 4));
    // At the next stop any view that is asked for counts again.
    run.take(40, json!({"stopped": 2})).unwrap();
    run.answer(41, 2, 2, 17);
    assert_eq!(run.reading(), ("current", Some("17".into()), None));
    assert_eq!(run.snapshot().answer_to, of(2, 2));
    // What cannot be read is no answer that values belong to.
    run.take(42, json!({"failed": {"stop": 2, "view": 4}}))
        .unwrap();
    assert_eq!(run.snapshot().answer_to, None);
}

/// GDB tells that it is at work when it likes, and the program may have gone on by then. That is never a
/// mistake, and changes neither the state nor the values.
#[test]
fn a_sign_of_life_only_tells_when_gdb_was_heard() {
    let run = Fixture::new(visible());
    let heard = |run: &Fixture| (run.snapshot().heard_at - run.start).as_millis();
    let look = |run: &Fixture| {
        (
            run.snapshot().status,
            run.reading(),
            run.snapshot().answer_to,
        )
    };
    let works = |at: u64, stop: u64| {
        let before = look(&run);
        assert_eq!(run.take(at, json!({"working": stop})), Ok(()));
        assert_eq!(look(&run), before, "{stop} at {at}");
    };
    works(5, 0);
    works(5, 1);
    run.take(10, json!({"stopped": 1})).unwrap();
    assert_eq!(heard(&run), 10);
    run.answer(20, 1, 1, 7);
    assert_eq!(heard(&run), 20);
    let revision = run.snapshot().revision;
    works(30, 1);
    assert_eq!(heard(&run), 30);
    assert_eq!(run.snapshot().revision, revision);
    // Of another stop: nothing is heard of this one.
    works(40, 0);
    works(41, 2);
    assert_eq!(heard(&run), 30);
    run.take(50, json!({"running": 1})).unwrap();
    works(60, 1);
    run.take(70, json!({"stopped": 2})).unwrap();
    works(80, 1);
    assert_eq!(heard(&run), 70);
    run.answer(90, 2, 1, 8);
    run.take(100, json!({"exited": 2})).unwrap();
    works(110, 2);
    assert_eq!(run.snapshot().status, ValuesStatus::Exited);
    assert!(read(&json!({"working": -1})).is_err());
}

/// What is coming keeps the room that it had, and nothing else of what was there.
#[test]
fn what_is_coming_has_the_size_of_before_and_no_value() {
    let run = Fixture::new(visible());
    let take = |stop: u64, value: serde_json::Value| {
        run.take(stop * 10, json!({"stopped": stop})).unwrap();
        let message = json!({"values": {"of": {"stop": stop, "view": 1}, "values": values(value)}});
        run.take(stop * 10 + 1, message).unwrap();
        let Reading::Current(values) = run.snapshot().reading else {
            panic!("no values");
        };
        format!("{:?}", values.functions[0].variables[0].value)
    };
    let one = || json!({"one": {"kind": "pair", "text": "(1, あ)"}});
    let row = |at: u64, length: Option<u64>| {
        let content = length
            .map(|length| json!({"length": length, "cells": vec!["9"; length.min(5) as usize]}));
        let missing = length.is_none().then_some("coming");
        json!({"at": [at], "content": content, "missing": missing})
    };
    let array = |column: u64, columns: u64, longest: u64, rows: &[serde_json::Value]| {
        json!({"total": 7, "whole": true, "first": 0, "longest": longest, "column": column,
               "columns": columns, "rows": rows})
    };
    let table = |array| json!({"table": {"kind": "number", "array": array}});
    let coming = |space: &str| json!({"coming": space});

    // Nothing was there before.
    assert_eq!(take(1, coming("one")), "Coming(One)");
    take(2, one());
    assert_eq!(take(3, coming("one")), "Coming(Width(7))");
    assert_eq!(take(4, coming("one")), "Coming(Width(7))", "still");
    // It is another variable with the same key.
    assert_eq!(take(5, coming("array")), "Coming(Array)");
    take(
        6,
        table(array(0, 5, 5, &[row(0, Some(5)), row(1, Some(2))])),
    );
    assert_eq!(take(7, coming("array")), "Coming(Rows(7))");
    assert_eq!(take(8, coming("array")), "Coming(Rows(7))", "still");
    assert_eq!(take(9, coming("one")), "Coming(One)");

    // The first rows of an array are shorter than the others were.
    let sizes = |stop, value| {
        let text = take(stop, table(value));
        let of = |name: &str| {
            let (_, rest) = text.split_once(&format!("{name}: ")).unwrap();
            rest.split(',').next().unwrap().parse::<u64>().unwrap()
        };
        ["longest", "column", "columns"].map(of)
    };
    let (short, missing) = (row(0, Some(2)), row(1, None));
    assert_eq!(sizes(20, array(0, 5, 9, &[row(0, Some(9))])), [9, 0, 5]);
    let part = [short.clone(), missing.clone()];
    assert_eq!(sizes(21, array(0, 2, 2, &part)), [9, 0, 5]);
    assert_eq!(sizes(22, array(0, 2, 2, &part)), [9, 0, 5], "still");
    // All rows are there, so it is as long as they are.
    assert_eq!(sizes(23, array(0, 2, 2, &[short])), [2, 0, 2]);
    assert_eq!(sizes(24, array(0, 2, 2, &part)), [2, 0, 2]);
    // Of a longer one only these columns were read, and that stays so.
    sizes(25, array(0, 5, 9, &[row(0, Some(9))]));
    assert_eq!(sizes(26, array(0, 3, 4, &[missing])), [9, 0, 3]);
}

/// What was asked for before the variables were hidden is over, also at the same stop.
#[test]
fn nothing_comes_from_before_the_variables_were_hidden() {
    let run = Fixture::new(visible());
    run.take(10, json!({"stopped": 1})).unwrap();
    run.answer(11, 1, 1, 1);
    let hidden = run.store.show(ValuesView::default(), run.at(20));
    // Neither while they are hidden, nor for the view that hides them.
    run.answer(21, 1, 1, 2);
    run.answer(21, 1, hidden, 2);
    let shown = run.store.show(visible(), run.at(30));
    assert_eq!((hidden, shown), (2, 3));
    run.answer(31, 1, 1, 3);
    run.answer(31, 1, hidden, 3);
    assert_eq!(run.reading(), ("current", Some("1".into()), None));
    let wider = ValuesView {
        size: ViewSize::of_area(90),
        ..visible()
    };
    assert_eq!(run.store.show(wider, run.at(40)), 4);
    run.answer(41, 1, shown, 4);
    assert_eq!(run.reading(), ("current", Some("4".into()), None));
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
            order: vec![VariableKey::of("main|0|\"g\""), VariableKey::of("b")],
            folded: [VariableKey::of("b")].into(),
            folded_functions: [FunctionKey::of("f")].into(),
            parts: [("a", Some(5)), ("bits", None)]
                .map(|(name, column)| {
                    let part = ArrayPart {
                        row: 2,
                        rows: 30,
                        column,
                    };
                    (VariableKey::of(name), part)
                })
                .into(),
            seen: Default::default(),
            size: ViewSize::of_area(90),
        },
        now,
    );
    let (number, line) = next.recv_timeout(LIMIT).unwrap().unwrap();
    assert_eq!(number, 1);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&line).unwrap(),
        json!({"view": 1, "visible": true, "order": ["main|0|\"g\"", "b"], "folded": ["f", "b"],
               "parts": {"a": [2, 30, 5], "bits": [2, 30, null]},
               "rows": 5, "columns": 31, "board": 90, "text": 90})
    );

    // What is on the screen is told if there is anything.
    let seen = [("a", (3, 5)), ("b", (0, 1))];
    let seen = seen.map(|(name, rows)| (VariableKey::of(name), rows));
    store.show(
        ValuesView {
            seen: seen.into(),
            ..visible()
        },
        now,
    );
    let (number, line) = feed.next_view(Some(1)).unwrap();
    let line = serde_json::from_slice::<serde_json::Value>(&line).unwrap();
    assert_eq!(
        (number, &line["seen"]),
        (2, &json!({"a": [3, 5], "b": [0, 1]}))
    );

    // A new run gets it as well, and whoever waits for the one before ends.
    let waiting = feed.clone();
    let ended = on_thread(move || waiting.next_view(Some(2)));
    let second = store.begin(generation(2), now);
    assert!(ended.recv_timeout(LIMIT).unwrap().is_none());
    assert_eq!(second.next_view(None).unwrap().0, 2);
    let waiting = second.clone();
    let admitted = on_thread(move || waiting.wait_until_admitted());
    assert!(admitted.recv_timeout(Duration::from_millis(50)).is_err());
    second.admit();
    assert!(admitted.recv_timeout(LIMIT).unwrap());
    let waiting = second.clone();
    let ended = on_thread(move || waiting.next_view(Some(2)));
    second.fail();
    assert!(ended.recv_timeout(LIMIT).unwrap().is_none());
}

#[test]
fn an_area_of_any_width_asks_for_no_more_than_it_can_show() {
    let size = |width| {
        let size = ViewSize::of_area(width);
        (size.columns, size.width)
    };
    assert_eq!(size(0), (1, 0));
    assert_eq!(size(60), (21, 60));
    assert_eq!(size(u16::MAX), (200, u16::MAX));
    // The same place as in GDB, also far behind the end.
    let starts = [0, 7, 10, 11, u64::MAX].map(|first| start_of(first, 20, 10));
    assert_eq!(starts, [0, 7, 10, 10, 10]);
    assert_eq!(start_of(3, 5, 10), 0);
    // Where nobody moved it: at the bit 0 of a bitset, and at the first element of the others.
    let first = |column, is_bits| start_of(first_column(column, is_bits), 20, 10);
    assert_eq!([first(None, false), first(None, true)], [0, 10]);
    assert_eq!([first(Some(3), false), first(Some(3), true)], [3, 3]);
}
