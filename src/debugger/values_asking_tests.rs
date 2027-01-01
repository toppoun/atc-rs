//! For tests with a real debugger: asks for the same variables again as long as some are missing.
//!
//! One reading of GDB has 20 ms, and the search for `main` 15 ms (`gdb_values.py`). On a busy PC that
//! can pass while GDB does not run at all, and then values or `main` are missing that are there the
//! next time. atc does not ask again by itself, so a test that wants to see them has to
//! ([`Asking::complete`]). That must hide nothing else:
//!
//! - **A value that is there is checked in every answer, and a wrong one fails at once**, whatever
//!   else is missing beside it. Only what is missing is asked for again.
//! - The question stays the same but for its number: the same stop, and with it the same thread (GDB
//!   sets both at once), and the same view. An answer to anything else fails, and so does one that
//!   does not agree with those before it.
//! - One answer has to have everything. Nothing is put together from several of them.
//! - What GDB says is coming is not asked for again, but waited for, and it has to come.
//! - There is a limit for how often and for how long ([`Patience`]), and every test writes how much it
//!   needed, so that a reading that became slow is noticed.
//!
//! Nothing here knows a debugger. The tests below play one.

use super::*;
use std::cell::RefCell;
use std::io::Write as _;
use std::time::Duration;

/// How long to wait before the next look for an answer.
const PAUSE: Duration = Duration::from_millis(1);

/// How often, and for how long, a test asks for what is missing. Only what comes after the first
/// answer to a question counts.
#[derive(Debug, Clone, Copy)]
pub(in crate::debugger) struct Patience {
    /// How many times one question is asked again.
    pub(in crate::debugger) times: u32,
    /// How long one question takes from its first answer on.
    pub(in crate::debugger) one: Duration,
    /// How long all questions of a test take together, as far as they were asked again.
    pub(in crate::debugger) all: Duration,
}

impl Patience {
    /// With 32 processes on 16 processors that never pause, 1 of 2,256 questions was asked again 3
    /// times in a row, 6 of them twice, and none more often. 5 leaves room for that, and is still few
    /// enough to notice a slow reading: when GDB took three times as long, up to 13 were needed.
    ///
    /// The limits of time only end a test whose answers do not come: a question took 219 ms at most.
    /// There can be 200 of them in a test, hence the last one.
    pub(in crate::debugger) const OF_A_TEST: Self = Self {
        times: 5,
        one: Duration::from_secs(5),
        all: Duration::from_secs(30),
    };
}

/// What one test asks for. When it ends, however that is, it writes what it needed: past the capture
/// of the test program, so that it is also seen after a success.
pub(in crate::debugger) struct Asking {
    /// `None` for one that writes nothing.
    test: Option<&'static str>,
    patience: Patience,
    /// The tests below have a clock of their own, so that none of them waits or depends on the PC.
    now: Box<dyn Fn() -> Instant>,
    began: Instant,
    /// The questions, each of them once.
    questions: u32,
    /// How many times one of them was asked again.
    pub(in crate::debugger) again: u32,
    /// The most times for the same one.
    most: u32,
    waited: Duration,
}

impl Asking {
    /// For the test `test`, which begins now: what it prepares counts for the time that it takes.
    pub(in crate::debugger) fn new(test: &'static str) -> Self {
        Self::with(test, Patience::OF_A_TEST)
    }

    pub(in crate::debugger) fn with(test: &'static str, patience: Patience) -> Self {
        Self {
            test: Some(test),
            patience,
            now: Box::new(Instant::now),
            began: Instant::now(),
            questions: 0,
            again: 0,
            most: 0,
            waited: Duration::ZERO,
        }
    }

    /// An answer in which nothing is missing. `first` is the first one for `view`, which was asked for
    /// last, and what it is the answer to. `check` looks at every answer: it fails if one of the values
    /// that are there is wrong, and says through [`Answer`] which ones have to be there.
    pub(in crate::debugger) fn complete(
        &mut self,
        store: &ValueStore,
        view: &ValuesView,
        first: (Question, Arc<Values>),
        check: &dyn Fn(&Answer<'_>),
    ) -> Arc<Values> {
        let began = (self.now)();
        let limit = (self.patience.one).min(self.patience.all.saturating_sub(self.waited));
        self.questions += 1;
        let (mut of, mut newest) = first;
        let mut earlier = Vec::new();
        let (mut missing, mut is_coming) = missing_in(&newest, &earlier, check);
        let mut again = 0;
        while !missing.is_empty() {
            if again == self.patience.times && !is_coming {
                self.give_up(&missing, again, began, "too often");
            }
            if self.since(began) >= limit {
                self.give_up(&missing, again, began, "too long");
            }
            if !is_coming {
                again += 1;
                self.again += 1;
                self.most = self.most.max(again);
                of.view = store.ask_again(view, of.view);
            }
            let next = loop {
                // Before the look: what came in time is found, however long the look takes.
                let is_over = self.since(began) >= limit;
                let values = store.answer_to(of);
                if let Some(values) = values.filter(|values| !Arc::ptr_eq(values, &newest)) {
                    break values;
                }
                if is_over {
                    self.give_up(&missing, again, began, "no answer in time");
                }
                std::thread::sleep(PAUSE);
            };
            earlier.push(std::mem::replace(&mut newest, next));
            // First: a wrong value is what has to be told, also of an answer that came too late.
            let found = missing_in(&newest, &earlier, check);
            if self.since(began) >= limit {
                self.give_up(&missing, again, began, "the answer came too late");
            }
            (missing, is_coming) = found;
        }
        if again > 0 {
            self.waited += self.since(began);
        }
        newest
    }

    fn since(&self, began: Instant) -> Duration {
        (self.now)().duration_since(began)
    }

    fn give_up(&self, missing: &[String], again: u32, began: Instant, why: &str) -> ! {
        panic!(
            "still missing: {}. Asked {again} times again in {:?}: {why} ({:?}, {:?} before)",
            missing.join(", "),
            self.since(began),
            self.patience,
            self.waited,
        )
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(test) = self.test {
            // In one piece: other tests may write at the same time.
            let line = format!("\n{test} asked {self}\n");
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
    }
}

impl std::fmt::Display for Asking {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} questions, {} times again, {} times in a row at most, {:.1?} in all",
            self.questions,
            self.again,
            self.most,
            self.since(self.began)
        )
    }
}

/// One answer, for whoever checks it. What has to be there is asked for here, and is remembered if it
/// is missing for want of time.
pub(in crate::debugger) struct Answer<'a> {
    pub(in crate::debugger) values: &'a Values,
    missing: RefCell<Vec<String>>,
    /// As far as what is missing comes by itself.
    coming: RefCell<Vec<String>>,
}

impl<'a> Answer<'a> {
    /// The function at this place, which has to be there. Only `main` can be missing, and only if the
    /// answer says that it was not looked for any further.
    pub(in crate::debugger) fn function(&self, at: usize) -> Option<&'a Function> {
        let Values {
            is_too_deep,
            functions,
        } = self.values;
        let found = functions.get(at);
        if found.is_none() {
            assert!(
                *is_too_deep && at > 0 && functions.len() == at,
                "no function {at}, and no reason for that: {:?}",
                self.values
            );
            self.miss("main".into(), Missing::LimitExceeded);
        }
        found
    }

    /// The value of the variable `name` of the function at this place, which has to be there.
    pub(in crate::debugger) fn value(&self, at: usize, name: &str) -> Option<&'a Shown> {
        let function = self.function(at)?;
        let found = (function.variables.iter()).find(|known| known.name == name);
        let found = found.unwrap_or_else(|| panic!("no {name} in {function:?}"));
        for why in [Missing::LimitExceeded, Missing::Coming] {
            if lacks(&found.value, why) {
                self.miss(format!("{name} of {}", function.name), why);
                return None;
            }
        }
        Some(&found.value)
    }

    fn miss(&self, what: String, why: Missing) {
        let known = match why {
            Missing::LimitExceeded => &self.missing,
            Missing::Coming => &self.coming,
        };
        let mut known = known.borrow_mut();
        if !known.contains(&what) {
            known.push(what);
        }
    }
}

/// Whether `value`, or one of its rows, is not there for this reason.
pub(in crate::debugger) fn lacks(value: &Shown, why: Missing) -> bool {
    match value {
        Shown::Coming(_) => why == Missing::Coming,
        Shown::LimitExceeded => why == Missing::LimitExceeded,
        Shown::Row { missing, .. } => *missing == Some(why),
        Shown::Table { array, .. } => array.rows.iter().any(|row| row.missing == Some(why)),
        Shown::Board(array) => array.rows.iter().any(|row| row.missing == Some(why)),
        _ => false,
    }
}

/// What is missing in `newest`, after everything that is there was checked, and whether all of that
/// comes by itself.
fn missing_in(
    newest: &Values,
    earlier: &[Arc<Values>],
    check: &dyn Fn(&Answer<'_>),
) -> (Vec<String>, bool) {
    let answer = Answer {
        values: newest,
        missing: RefCell::default(),
        coming: RefCell::default(),
    };
    check(&answer);
    for earlier in earlier {
        assert_agree(earlier, newest);
    }
    let missing = answer.missing.into_inner();
    if missing.is_empty() {
        (answer.coming.into_inner(), true)
    } else {
        (missing, false)
    }
}

/// Both can be answers to the same question: the same functions and variables in the same order, and
/// the same value wherever both have one.
fn assert_agree(earlier: &Values, newest: &Values) {
    // Without `main`, there is one function less, and `Answer::function` says whether it may be so.
    for (one, other) in earlier.functions.iter().zip(&newest.functions) {
        assert_eq!(
            (&one.key, &one.name, one.is_main, one.folded),
            (&other.key, &other.name, other.is_main, other.folded),
            "another function than before"
        );
        let places = |function: &Function| {
            let variables = function.variables.iter();
            let places = variables.map(|it| (it.key.clone(), it.block.clone(), it.name.clone()));
            places.collect::<Vec<_>>()
        };
        assert_eq!(places(one), places(other), "other variables than before");
        for (one, other) in one.variables.iter().zip(&other.variables) {
            let is_whole = |it: &Variable| {
                let why = [Missing::Coming, Missing::LimitExceeded];
                !why.iter().any(|why| lacks(&it.value, *why))
            };
            if is_whole(one) && is_whole(other) {
                assert_eq!(one, other, "another value than before");
            } else if let (Shown::Table { array: one, .. }, Shown::Table { array: other, .. }) =
                (&one.value, &other.value)
            {
                // The rows that both have. The longest one, and with it the column, is not known yet.
                assert_eq!(one.total, other.total, "another number of rows than before");
                for (one, other) in one.rows.iter().zip(&other.rows) {
                    if let (Some(known), Some(content)) = (&one.content, &other.content) {
                        assert_eq!(one.indices, other.indices, "another row than before");
                        assert_eq!(known.length, content.length, "another row than before");
                    }
                }
            }
        }
    }
}

impl ValueStore {
    /// The number of the last stop that GDB told of.
    pub(in crate::debugger) fn stop(&self) -> u64 {
        self.lock().run.as_ref().expect("a run").stop
    }

    /// Asks for `view` once more, which has to be the one that was asked for last, as `number`.
    /// [`Self::show`] does nothing for the same view. Returns the new number.
    fn ask_again(&self, view: &ValuesView, number: u64) -> u64 {
        let mut inner = self.lock();
        assert_eq!(
            (inner.number, &inner.view),
            (number, view),
            "something else was asked for"
        );
        inner.number += 1;
        let number = inner.number;
        drop(inner);
        self.changed.notify_all();
        number
    }

    /// The answer to the newest question, once it has come. Fails if that is not `of`.
    fn answer_to(&self, of: Question) -> Option<Arc<Values>> {
        let snapshot = self.snapshot().expect("a run");
        assert!(
            matches!(snapshot.status, ValuesStatus::Stopped(_)),
            "the program does not stand any more: {snapshot:?}"
        );
        if !snapshot.is_answered {
            return None;
        }
        let Reading::Current(values) = snapshot.reading else {
            panic!("no values: {snapshot:?}");
        };
        assert_eq!(
            snapshot.answer_to,
            Some(of),
            "the answer to something else than what was asked for"
        );
        Some(values)
    }
}

// ---------------------------------------------------------------------------------------------
// The tests of the above, without a debugger.

use serde_json::{Value, json};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// What a debugger that is played does when it is asked.
enum Step {
    Say(Value),
    /// So much time goes by. None does by itself.
    Pass(Duration),
}
use Step::{Pass, Say};

fn one(text: &str) -> Value {
    json!({"one": {"kind": "number", "text": text}})
}

/// The part of `a` that is asked for, from its element `first` on.
fn row(first: u64) -> Value {
    json!({"row": {"kind": "number", "length": 100, "first": first,
                   "cells": [first.to_string(), (first + 1).to_string()]}})
}

fn missing() -> Value {
    json!("limitExceeded")
}

fn function(name: &str, variables: &[(&str, Value)]) -> Value {
    let variables = variables.iter().map(|(variable, value)| {
        json!({"key": format!("{name}|0|{variable}"), "block": "0-10", "name": variable,
               "value": value})
    });
    json!({"key": name, "name": format!("{name}()"), "main": name == "main", "folded": null,
           "variables": variables.collect::<Vec<_>>()})
}

/// What a debugger finds: `d` and `a` of `down`, and `s` of `main`.
fn found(d: Value, a: Value, s: Value) -> Value {
    json!({"tooDeep": false,
           "functions": [function("down", &[("d", d), ("a", a)]), function("main", &[("s", s)])]})
}

fn whole() -> Value {
    found(one("0"), row(7), one("5"))
}

fn without_a() -> Value {
    found(one("0"), missing(), one("5"))
}

fn without_main() -> Value {
    json!({"tooDeep": true, "functions": [function("down", &[("d", one("0")), ("a", row(7))])]})
}

/// What a test of `found` wants to see, with `a` from the element 7 on.
fn check(answer: &Answer<'_>) {
    let is = |at: usize, name: &str, wanted: Value| {
        if let Some(value) = answer.value(at, name) {
            assert_eq!(*value, serde_json::from_value(wanted).unwrap(), "{name}");
        }
    };
    is(0, "d", one("0"));
    is(0, "a", row(7));
    is(1, "s", one("5"));
}

/// The answer `values` for the view with this number, at the stop at which the program stands.
fn answer(view: u64, values: Value) -> Step {
    answer_at(1, view, values)
}

fn answer_at(stop: u64, view: u64, values: Value) -> Step {
    Say(json!({"values": {"of": {"stop": stop, "view": view}, "values": values}}))
}

fn nobody_asks(_: u32, _: u64) -> Vec<Step> {
    unreachable!("nobody asks again")
}

/// A test with a debugger that is played, and the time that went by in it.
struct Played {
    asking: Asking,
    time: Arc<Mutex<Duration>>,
    /// What the debugger does after its first answer, before anybody asks again.
    later: Vec<Step>,
}

/// What came of a question.
struct Outcome {
    /// Or why it failed.
    values: Result<Arc<Values>, String>,
    /// What the debugger was asked, each time without the number.
    views: Vec<Value>,
    asking: Asking,
}

impl Outcome {
    fn assert_whole(&self) {
        let values = self.values.as_ref().expect("an answer");
        assert_eq!(**values, serde_json::from_value(whole()).unwrap());
    }

    /// Fails unless it failed for the reason `why`, after it was asked again so many times.
    fn assert_failed(&self, why: &str, again: u32) {
        let reason = self.values.as_ref().expect_err("a failure");
        assert!(reason.contains(why), "{why:?} is not in {reason:?}");
        assert_eq!(self.asking.again, again, "{reason}");
        assert_eq!(self.views.len() as u32, again + 1, "{reason}");
    }
}

/// Asks a debugger that answers `first`, and that does what `reply` returns whenever it is asked
/// again: `reply` gets how many times that was, and the number of the view.
fn ask(first: Value, reply: impl FnMut(u32, u64) -> Vec<Step> + Send) -> Outcome {
    let mut played = Played::new();
    let (values, views) = played.ask(first, reply, &|_| {});
    Outcome {
        values,
        views,
        asking: played.asking,
    }
}

impl Played {
    fn new() -> Self {
        let start = Instant::now();
        let time = Arc::new(Mutex::new(Duration::ZERO));
        let clock = Arc::clone(&time);
        let mut asking = Asking::new("this one");
        asking.test = None;
        asking.now = Box::new(move || start + *clock.lock().unwrap());
        asking.began = start;
        Self {
            asking,
            time,
            later: Vec::new(),
        }
    }

    /// As the function `ask`, for one of several questions. `meanwhile` gets the store whenever an
    /// answer is checked.
    fn ask(
        &mut self,
        first: Value,
        mut reply: impl FnMut(u32, u64) -> Vec<Step> + Send,
        meanwhile: &dyn Fn(&ValueStore),
    ) -> (Result<Arc<Values>, String>, Vec<Value>) {
        let store = Arc::new(ValueStore::default());
        let part = ArrayPart {
            column: Some(7),
            ..ArrayPart::default()
        };
        let view = ValuesView {
            is_visible: true,
            order: vec![VariableKey::of("down|0|a")],
            parts: [(VariableKey::of("down|0|a"), part)].into(),
            size: ViewSize::of_area(3),
            ..ValuesView::default()
        };
        let number = store.show(view.clone(), Instant::now());
        let feed = store.begin(ExecutionGeneration(1), Instant::now());
        feed.admit();
        let run = |step: Step| match step {
            Say(message) => {
                let line = serde_json::to_vec(&message).unwrap();
                feed.take(&line, Instant::now()).expect("a valid message");
            }
            Pass(time) => *self.time.lock().unwrap() += time,
        };
        run(Say(json!({"stopped": 1})));
        run(answer(number, first));
        assert_eq!(store.stop(), 1);
        let of = Question {
            stop: 1,
            view: number,
        };
        let first = store.answer_to(of).unwrap();
        let without_number = |line: Vec<u8>| {
            let mut view: Value = serde_json::from_slice(&line).unwrap();
            view.as_object_mut().unwrap().remove("view").unwrap();
            view
        };
        let (_, line) = feed.next_view(None).unwrap();
        let mut views = vec![without_number(line)];
        let asking = &mut self.asking;
        let later = std::mem::take(&mut self.later);
        let values = std::thread::scope(|scope| {
            scope.spawn(|| {
                later.into_iter().for_each(run);
                let mut known = number;
                while let Some((newest, line)) = feed.next_view(Some(known)) {
                    known = newest;
                    views.push(without_number(line));
                    reply(views.len() as u32 - 1, newest)
                        .into_iter()
                        .for_each(run);
                }
            });
            let values = catch_unwind(AssertUnwindSafe(|| {
                asking.complete(&store, &view, (of, first), &|answer| {
                    check(answer);
                    meanwhile(&store);
                })
            }));
            // The debugger above has nothing more to wait for.
            feed.end();
            values.map_err(|reason| *reason.downcast::<String>().expect("a message with values"))
        });
        (values, views)
    }
}

#[test]
fn an_answer_with_everything_is_not_asked_for_again() {
    let outcome = ask(whole(), nobody_asks);
    outcome.assert_whole();
    assert_eq!(outcome.views.len(), 1);
    let Asking {
        questions,
        again,
        most,
        waited,
        ..
    } = outcome.asking;
    assert_eq!((questions, again, most), (1, 0, 0));
    assert_eq!(waited, Duration::ZERO);
}

/// A value, all values, and `main`. What is asked for again is the same but for its number.
#[test]
fn what_is_missing_is_asked_for_again() {
    for first in [
        without_a(),
        found(missing(), missing(), missing()),
        without_main(),
    ] {
        let time = Duration::from_millis(30);
        let outcome = ask(first, |_, view| vec![Pass(time), answer(view, whole())]);
        outcome.assert_whole();
        assert_eq!(outcome.views.len(), 2);
        assert_eq!(outcome.views[0], outcome.views[1]);
        assert_eq!(outcome.views[0]["parts"]["down|0|a"], json!([0, 5, 7]));
        let Asking {
            questions,
            again,
            most,
            waited,
            ..
        } = outcome.asking;
        assert_eq!((questions, again, most, waited), (1, 1, 1, time));
    }
}

/// A whole value and a row that are coming are waited for, and not asked for again. What has to be asked
/// for again beside them is.
#[test]
fn what_is_coming_is_waited_for() {
    let coming = || json!({"coming": "array"});
    let rows = |last: Value| {
        let row = |at: u64, missing: Value| {
            let content = missing
                .is_null()
                .then(|| json!({"length": 1, "cells": ["7"]}));
            json!({"at": [at], "content": content, "missing": missing})
        };
        let rows = [row(0, Value::Null), row(1, last)];
        json!({"table": {"kind": "number", "array": {
            "total": 2, "whole": true, "first": 0, "longest": 1, "column": 0, "columns": 1,
            "rows": rows}}})
    };
    let first = found(one("0"), coming(), one("5"));
    let asked = |first: Value, later: Vec<Step>, reply: &(dyn Fn(u32, u64) -> Vec<Step> + Sync)| {
        let mut played = Played::new();
        played.later = later;
        let (values, views) = played.ask(first, reply, &|_| {});
        Outcome {
            values,
            views,
            asking: played.asking,
        }
    };
    let later = vec![answer(1, first.clone()), answer(1, whole())];
    let outcome = asked(first.clone(), later, &nobody_asks);
    outcome.assert_whole();
    assert_eq!((outcome.views.len(), outcome.asking.again), (1, 0));

    // It has to come.
    let time = Patience::OF_A_TEST.one;
    for value in [coming(), rows(json!("coming"))] {
        let first = found(one("0"), value, one("5"));
        let outcome = asked(first, vec![Pass(time)], &nobody_asks);
        outcome.assert_failed("still missing: a of down(). Asked 0 times again", 0);
    }

    // A wrong value is told in every answer, and a limit asks again.
    let wrong = found(one("1"), coming(), one("5"));
    asked(first.clone(), vec![answer(1, wrong)], &nobody_asks).assert_failed("left == right", 0);
    for limited in [missing(), rows(json!("limitExceeded"))] {
        let later = vec![answer(1, found(one("0"), limited, one("5")))];
        let outcome = asked(first.clone(), later, &|_, view| vec![answer(view, whole())]);
        outcome.assert_whole();
        assert_eq!((outcome.views.len(), outcome.asking.again), (2, 1));
    }
}

/// Two answers of which each has what the other one lacks are not enough.
#[test]
fn one_answer_has_to_have_everything() {
    let outcome = ask(found(missing(), row(7), one("5")), |again, view| {
        let values = match again {
            1 => without_a(),
            2 => without_main(),
            _ => whole(),
        };
        vec![answer(view, values)]
    });
    outcome.assert_whole();
    assert_eq!((outcome.asking.again, outcome.asking.most), (3, 3));
}

/// Also if other values are missing in the same answer, or `main`, and also in a later answer.
#[test]
fn a_wrong_value_fails_without_another_question() {
    let mut deep = without_main();
    deep["functions"][0]["variables"][0]["value"] = one("1");
    for wrong in [
        found(one("1"), row(7), one("5")),
        found(one("1"), missing(), one("5")),
        found(missing(), missing(), one("6")),
        found(json!("unreadable"), missing(), one("5")),
        // Another part of the array than the one that was asked for.
        found(missing(), row(8), one("5")),
        deep,
    ] {
        ask(wrong.clone(), nobody_asks).assert_failed("left == right", 0);
        let first = found(missing(), missing(), missing());
        ask(first.clone(), |_, view| vec![answer(view, wrong.clone())])
            .assert_failed("left == right", 1);
        // What is wrong is told rather than that it came too late.
        let late = Patience::OF_A_TEST.one;
        let outcome = ask(first, |_, view| {
            vec![answer(view, wrong.clone()), Pass(late)]
        });
        outcome.assert_failed("left == right", 1);
    }
}

/// Without a word about it, a function that is missing is a wrong answer. So is one without the
/// function that stopped, which is never missing for want of time, and one without a variable.
#[test]
fn what_is_missing_without_a_reason_is_wrong() {
    let mut silent = without_main();
    silent["tooDeep"] = json!(false);
    let nothing = json!({"tooDeep": true, "functions": []});
    let mut fewer = whole();
    let variables = &mut fewer["functions"][0]["variables"];
    variables.as_array_mut().unwrap().pop();
    for (wrong, why) in [
        (silent, "no reason"),
        (nothing, "no reason"),
        (fewer, "no a in"),
    ] {
        ask(wrong, nobody_asks).assert_failed(why, 0);
    }
}

/// Whatever differs from what the answers before had makes it one to another question.
#[test]
fn an_answer_that_does_not_agree_with_those_before_fails() {
    // `d` and `s` are missing, so that `check` finds nothing wrong with any of these.
    let first = || found(missing(), row(7), missing());
    let changed = |change: &dyn Fn(&mut Value)| {
        let mut values = first();
        change(&mut values["functions"]);
        values
    };
    let swap = |functions: &mut Value| {
        let variables = functions[0]["variables"].as_array_mut().unwrap();
        variables.swap(0, 1);
    };
    for (other, why) in [
        (
            changed(&|it| it[0]["key"] = json!("up")),
            "another function",
        ),
        (
            changed(&|it| it[0]["name"] = json!("up()")),
            "another function",
        ),
        (
            changed(&|it| it[1]["key"] = json!("other")),
            "another function",
        ),
        (changed(&swap), "other variables"),
        (
            changed(&|it| it[0]["variables"][0]["block"] = json!("10-20")),
            "other variables",
        ),
        (
            changed(&|it| it[1]["variables"][0]["key"] = json!("main|1|s")),
            "other variables",
        ),
        (
            changed(&|it| it[0]["variables"][1]["marks"] = json!({"heap": true})),
            "another value",
        ),
    ] {
        ask(first(), |_, view| vec![answer(view, other.clone())]).assert_failed(why, 1);
    }

    // Not only the last one: `e`, which `check` knows nothing of, is missing in between.
    let with = |e: Value| {
        let mut values = without_a();
        let variables = &mut values["functions"][0]["variables"];
        let e = function("down", &[("e", e)])["variables"][0].take();
        variables.as_array_mut().unwrap().push(e);
        values
    };
    let outcome = ask(with(one("1")), |again, view| {
        let e = if again == 1 { missing() } else { one("2") };
        vec![answer(view, with(e))]
    });
    outcome.assert_failed("another value", 2);
}

/// Once the program has gone on, another thread can be the one that stopped.
#[test]
fn an_answer_for_another_stop_fails() {
    let outcome = ask(without_a(), |_, view| {
        vec![Say(json!({"stopped": 2})), answer_at(2, view, whole())]
    });
    outcome.assert_failed("something else than what was asked for", 1);
    let outcome = ask(without_a(), |_, _| vec![Say(json!({"running": 1}))]);
    outcome.assert_failed("does not stand any more", 1);
    // One for an earlier stop is none at all.
    let outcome = ask(without_a(), |_, view| {
        let time = Patience::OF_A_TEST.one;
        vec![answer_at(0, view, whole()), Pass(time)]
    });
    outcome.assert_failed("no answer in time", 1);
}

/// The answer to an earlier question comes late, or the variables cannot be read, or somebody else
/// asks for something in between.
#[test]
fn an_answer_to_another_question_is_none() {
    let time = Patience::OF_A_TEST.one;
    let outcome = ask(without_a(), |_, view| {
        vec![answer(view - 1, whole()), Pass(time)]
    });
    outcome.assert_failed("no answer in time", 1);
    let outcome = ask(without_a(), |_, view| {
        vec![Say(json!({"failed": {"stop": 1, "view": view}}))]
    });
    outcome.assert_failed("no values", 1);

    let mut played = Played::new();
    let other = |store: &ValueStore| {
        let view = ValuesView {
            is_visible: true,
            ..ValuesView::default()
        };
        store.show(view, Instant::now());
    };
    let (values, _) = played.ask(without_a(), |_, _| Vec::new(), &other);
    let reason = values.expect_err("a failure");
    assert!(reason.contains("something else was asked for"), "{reason}");
}

#[test]
fn what_stays_missing_fails_after_so_many_times() {
    for (first, what) in [(without_a(), "a of down()"), (without_main(), "main")] {
        let outcome = ask(first.clone(), |_, view| vec![answer(view, first.clone())]);
        let why = format!("still missing: {what}. Asked 5 times again in 0ns: too often");
        outcome.assert_failed(&why, 5);
        assert_eq!(outcome.asking.most, 5);
    }
}

/// What the fifth time brings still counts. If something is missing then too, nobody asks a sixth time,
/// although everything would be there.
#[test]
fn the_fifth_time_is_the_last_one() {
    for lacking in [without_a, without_main] {
        let with_fifth = |fifth: fn() -> Value| {
            ask(lacking(), move |again, view| {
                let values = match again {
                    1..=4 => lacking(),
                    5 => fifth(),
                    _ => whole(),
                };
                vec![answer(view, values)]
            })
        };
        let outcome = with_fifth(whole);
        outcome.assert_whole();
        let Asking { again, most, .. } = outcome.asking;
        assert_eq!((again, most, outcome.views.len()), (5, 5, 6));
        with_fifth(lacking).assert_failed("too often", 5);
    }
}

/// No answer, one that has everything but comes too late, and slow ones that lack something.
#[test]
fn what_stays_missing_fails_after_a_time() {
    let first = || found(missing(), missing(), one("5"));
    let limit = Patience::OF_A_TEST.one;
    let why = "still missing: d of down(), a of down(). Asked 1 times again in 5s: ";
    let outcome = ask(first(), |_, _| vec![Pass(limit)]);
    outcome.assert_failed(&format!("{why}no answer in time"), 1);
    let outcome = ask(first(), |_, view| vec![Pass(limit), answer(view, whole())]);
    outcome.assert_failed(why, 1);
    let outcome = ask(first(), |_, view| {
        vec![Pass(limit / 4), answer(view, first())]
    });
    outcome.assert_failed("still missing: d of down(), a of down(). Asked 4 times", 4);
    // A moment earlier, all is well.
    let time = limit - Duration::from_millis(1);
    ask(first(), |_, view| vec![Pass(time), answer(view, whole())]).assert_whole();
}

/// Each question is asked again only once and gets its answer, but all of them together take too long.
#[test]
fn all_questions_of_a_test_have_a_limit_together() {
    let mut played = Played::new();
    let time = Duration::from_secs(4);
    let slow = |_, view| vec![Pass(time), answer(view, whole())];
    for turn in 1..=7 {
        let (values, _) = played.ask(without_a(), slow, &|_| {});
        assert!(values.is_ok(), "{turn}: {values:?}");
        assert_eq!(played.asking.waited, time * turn);
    }
    // 28 of 30 seconds are over.
    let (values, _) = played.ask(without_a(), slow, &|_| {});
    let reason = values.expect_err("a failure");
    assert!(reason.contains("still missing: a of down()"), "{reason}");
    assert_eq!((played.asking.questions, played.asking.again), (8, 8));
    assert_eq!(played.asking.most, 1);

    // Once all of it is used up, only what needs no other question goes on.
    played.asking.waited = Patience::OF_A_TEST.all;
    let (values, _) = played.ask(whole(), nobody_asks, &|_| {});
    assert!(values.is_ok());
    let (values, _) = played.ask(without_a(), nobody_asks, &|_| {});
    assert!(values.expect_err("a failure").contains("too long"));
}

#[test]
fn a_test_says_what_it_needed() {
    let mut played = Played::new();
    let Patience { times, one, all } = played.asking.patience;
    let seconds = Duration::from_secs;
    assert_eq!((times, one, all), (5, seconds(5), seconds(30)));
    let asking = &mut played.asking;
    (asking.questions, asking.again, asking.most) = (204, 80, 2);
    *played.time.lock().unwrap() = Duration::from_millis(1234);
    assert_eq!(
        asking.to_string(),
        "204 questions, 80 times again, 2 times in a row at most, 1.2s in all"
    );
}
