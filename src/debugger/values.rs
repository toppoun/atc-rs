//! The variables of the debugged program, for a screen that shows them.
//!
//! GDB reads them itself at every stop (`adapter/gdb_values.py`) and sends them to atc through a
//! pipe of the run (`platform/windows/values_pipe.rs`), past the editor. This module has what both
//! sides say to each other, and [`ValueStore`], which keeps what may be shown now. The front end
//! says what it shows ([`ValuesView`]) and looks at the store ([`ValuesSnapshot`]) whenever it
//! draws; nothing waits for it, and nothing else of a session depends on this.
//!
//! **An old value is never given for a new one.** Every run has pipes of its own, GDB counts the
//! stops of a run, and atc counts the views. An answer has both numbers, and only the one for the
//! stop at which the program stands now and for the newest view counts. What was shown before stays
//! available until then ([`Reading::Awaited`]), with the moment from which it is awaited, so that
//! the front end can keep it for a moment instead of flickering.
//!
//! What comes through the pipe is checked completely before any of it counts ([`Feed::take`]). A
//! message that is not valid ends the variables of that run, and nothing else.
//!
//! Only Windows has this. Elsewhere no run ever begins in the store.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use super::types::ExecutionGeneration;

/// The most bytes of one message, in both directions (`MAX_LINE` in `gdb_values.py`).
pub(super) const MAX_LINE: usize = 1024 * 1024;

/// What stands for a character of a board that could move the others: a control character, one that
/// is not ASCII, or one that the program has not written yet.
pub(crate) const HIDDEN: char = '·';

// ---------------------------------------------------------------------------------------------
// What is shown.

/// Tells a variable from every other one of the program: its function, the block that declares it,
/// and its name. It stays the same at every stop and in every run of the same program.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct VariableKey(String);

#[cfg(test)]
impl VariableKey {
    pub(crate) fn of(text: &str) -> Self {
        Self(text.into())
    }
}

/// From where on an array is visible, counted from 0. An array with one dimension has only columns.
/// One whose rows are strings has a column for each character.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Position {
    pub(crate) row: u64,
    pub(crate) column: u64,
}

/// What the front end shows of the variables at the moment, or can show in a moment while the user
/// changes the size of the area. GDB reads nothing while they are not visible, and never more than
/// this.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ValuesView {
    pub(crate) is_visible: bool,
    /// The array that is read first, so that it is there whatever is before it.
    pub(crate) selected: Option<VariableKey>,
    /// Where the arrays are that do not begin at their first element.
    pub(crate) positions: BTreeMap<VariableKey, Position>,
    pub(crate) size: ViewSize,
}

/// How much of each value is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ViewSize {
    rows: u16,
    /// The elements of a row.
    columns: u16,
    /// The characters of a row of a board, and those of a value that is no array.
    width: u16,
}

impl ViewSize {
    /// The rows of the array that is selected, and more than any other one shows.
    const ROWS: u16 = 10;
    const MAX_COLUMNS: u16 = 200;

    /// What fits in an area with this width: an element of an array has 3 columns with what stands
    /// between it and the next one, or more, and one of a board has one.
    pub(crate) fn of_area(width: u16) -> Self {
        Self {
            rows: Self::ROWS,
            columns: (width / 3 + 1).min(Self::MAX_COLUMNS),
            width,
        }
    }

    pub(crate) fn rows(self) -> u16 {
        self.rows
    }

    pub(crate) fn columns(self) -> u16 {
        self.columns
    }

    pub(crate) fn width(self) -> u16 {
        self.width
    }
}

/// The variables at one stop, as far as they were visible.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Values {
    /// `main` was not looked for any further, because too many calls lie before it. Without this,
    /// a missing function is no failure: the program stands where none of its own runs.
    #[serde(rename = "tooDeep")]
    pub(crate) is_too_deep: bool,
    /// The function in which the program stopped, and then `main`. One if both are the same, and
    /// none after the end of `main`.
    pub(crate) functions: Vec<Function>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Function {
    /// As GDB calls it, with its parameters. A long one is cut off.
    pub(crate) name: String,
    #[serde(rename = "main")]
    pub(crate) is_main: bool,
    /// Those that are declared by now: arguments first, then from the outermost block inwards.
    pub(crate) variables: Vec<Variable>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Variable {
    pub(crate) key: VariableKey,
    pub(crate) name: String,
    pub(crate) value: Shown,
}

/// A value in the form of `assets/debug.hpp`. No text has a character that a terminal obeys.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Shown {
    /// No array.
    One { kind: Kind, text: String },
    /// An array with one dimension.
    Row {
        /// Of its elements.
        kind: Kind,
        length: u64,
        /// The first one in `cells`.
        first: u64,
        cells: Vec<String>,
    },
    /// An array with 2 dimensions or more.
    Table {
        /// Of its elements.
        kind: Kind,
        array: Rows<Vec<String>>,
    },
    /// Rows of characters without anything between them: a `vector<string>`, and an array whose
    /// rows are `vector<char>`. All of them are ASCII or [`HIDDEN`], one for each byte.
    Board(Rows<String>),
    /// A type that is not read at all.
    Unsupported,
    /// It cannot be read.
    Unreadable,
    /// It did not fit in what one reading takes, for its size or for its time. The array that is
    /// selected is read first, so mostly it is there once it is selected.
    LimitExceeded,
}

/// What a value is, for how it is aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    /// Also the modint of ACL.
    Number,
    Bool,
    Character,
    Text,
    Pair,
}

/// The innermost rows of an array, in the order of their indices.
#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Rows<Cells> {
    /// How many rows the array has.
    pub(crate) total: u64,
    /// `total` is all of them. Otherwise it has more, which were not counted.
    #[serde(rename = "whole")]
    pub(crate) is_whole: bool,
    /// The first one in `rows`.
    pub(crate) first: u64,
    /// The first element in the cells of every row.
    pub(crate) column: u64,
    pub(crate) rows: Vec<Row<Cells>>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Row<Cells> {
    /// The index in every dimension but the innermost one.
    #[serde(rename = "at")]
    pub(crate) indices: Vec<u64>,
    /// `None` if it cannot be read.
    pub(crate) content: Option<RowContent<Cells>>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RowContent<Cells> {
    /// How many elements the row has. If it has some but no cells, it ends before the part that is
    /// shown.
    pub(crate) length: u64,
    pub(crate) cells: Cells,
}

// ---------------------------------------------------------------------------------------------
// The messages.

/// Something that `gdb_values.py` never writes.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Broken;

/// A line from GDB. The numbers are those of the stop.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Message {
    Stopped(u64),
    /// It went on after that stop.
    Running(u64),
    /// The program has ended after that stop.
    Exited(u64),
    Values(Answer),
    /// What was asked for could not be read.
    Failed(Question),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    of: Question,
    values: Values,
}

/// What an answer is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    stop: u64,
    view: u64,
}

/// A line to GDB: `View` in `gdb_values.py`.
#[derive(Debug, Serialize)]
struct ViewMessage<'a> {
    view: u64,
    visible: bool,
    selected: Option<&'a VariableKey>,
    positions: BTreeMap<&'a VariableKey, (u64, u64)>,
    rows: u16,
    columns: u16,
    board: u16,
    text: u16,
}

impl Message {
    fn read(line: &[u8]) -> Result<Self, Broken> {
        let mut message = serde_json::from_slice(line).map_err(|_| Broken)?;
        if let Self::Values(Answer { values, .. }) = &mut message {
            values.check()?;
        }
        Ok(message)
    }
}

impl Values {
    /// Refuses numbers that do not fit together, so that whoever draws can count with them, and
    /// makes every text safe for a terminal. GDB does the second as well.
    fn check(&mut self) -> Result<(), Broken> {
        for function in &mut self.functions {
            make_safe(&mut function.name);
            for variable in &mut function.variables {
                make_safe(&mut variable.name);
                match &mut variable.value {
                    Shown::One { text, .. } => make_safe(text),
                    Shown::Row {
                        length,
                        first,
                        cells,
                        ..
                    } => {
                        check_part(*first, cells.len(), *length)?;
                        cells.iter_mut().for_each(make_safe);
                    }
                    Shown::Table { array, .. } => {
                        array.check(Vec::len)?;
                        for cells in array.cells() {
                            cells.iter_mut().for_each(make_safe);
                        }
                    }
                    Shown::Board(array) => {
                        array.check(|cells| cells.chars().count())?;
                        for cells in array.cells() {
                            *cells = cells.chars().map(drawn).collect();
                        }
                    }
                    Shown::Unsupported | Shown::Unreadable | Shown::LimitExceeded => {}
                }
            }
        }
        Ok(())
    }
}

impl<Cells> Rows<Cells> {
    fn check(&self, count: impl Fn(&Cells) -> usize) -> Result<(), Broken> {
        check_part(self.first, self.rows.len(), self.total)?;
        for row in &self.rows {
            if let Some(RowContent { length, cells }) = &row.content {
                match count(cells) {
                    0 => {}
                    count => check_part(self.column, count, *length)?,
                }
            }
        }
        // Every row has as many indices, and one at least.
        let dimensions = self.rows.first().map_or(1, |row| row.indices.len());
        let is_even = (self.rows.iter()).all(|row| row.indices.len() == dimensions);
        (dimensions > 0 && is_even).then_some(()).ok_or(Broken)
    }

    fn cells(&mut self) -> impl Iterator<Item = &mut Cells> {
        let contents = self.rows.iter_mut().filter_map(|row| row.content.as_mut());
        contents.map(|content| &mut content.cells)
    }
}

/// Whether `count` elements from `first` on lie within `length`.
fn check_part(first: u64, count: usize, length: u64) -> Result<(), Broken> {
    let count = u64::try_from(count).map_err(|_| Broken)?;
    match first.checked_add(count) {
        Some(end) if end <= length => Ok(()),
        _ => Err(Broken),
    }
}

/// Writes characters that a terminal obeys, or that change the order of others, as `\x1b`.
fn make_safe(text: &mut String) {
    let is_unsafe = |character: char| {
        character.is_control()
            || matches!(character, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    if !text.contains(is_unsafe) {
        return;
    }
    let mut safe = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        match u32::from(character) {
            code if is_unsafe(character) && code < 0x100 => {
                safe.push_str(&format!("\\x{code:02x}"))
            }
            code if is_unsafe(character) => safe.push_str(&format!("\\u{{{code:x}}}")),
            _ => safe.push(character),
        }
    }
    *text = safe;
}

fn drawn(character: char) -> char {
    match character {
        ' '..='~' => character,
        _ => HIDDEN,
    }
}

/// Cuts what comes through a pipe into lines.
#[derive(Debug, Default)]
pub(super) struct Lines {
    /// The start of a line whose end has not come yet.
    held: Vec<u8>,
}

impl Lines {
    /// Gives every line that ends in `bytes` to `take`, without its end. A line that is longer than
    /// [`MAX_LINE`] is refused, also before its end comes.
    pub(super) fn add(
        &mut self,
        bytes: &[u8],
        mut take: impl FnMut(&[u8]) -> Result<(), Broken>,
    ) -> Result<(), Broken> {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            if self.held.len() + part.len() > MAX_LINE {
                return Err(Broken);
            }
            self.held.extend_from_slice(part);
            if self.held.pop_if(|byte| *byte == b'\n').is_some() {
                take(&self.held)?;
                self.held.clear();
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// The store.

/// What may be shown now.
#[derive(Debug, Clone)]
pub(crate) struct ValuesSnapshot {
    /// The run that the rest is about.
    pub(crate) generation: ExecutionGeneration,
    /// Another number for everything that is different from an earlier snapshot of the session.
    pub(crate) revision: u64,
    pub(crate) status: ValuesStatus,
    pub(crate) reading: Reading,
    /// The program stands, and what came is for the newest view: nothing is on its way.
    pub(crate) is_answered: bool,
}

/// Where the program is, as far as the variables are concerned. How a run or a session goes is told
/// by its events alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValuesStatus {
    /// GDB has not opened the pipes yet, or atc has not looked at who did. Short, and before the
    /// program runs; one that lasts means that there will be no variables.
    Connecting,
    Running,
    /// Since that moment.
    Stopped(Instant),
    /// The program has ended.
    Exited,
    /// There are no variables in this run any more: the pipes could not be made, somebody else
    /// opened them, GDB closed them, or what came was not valid.
    Unavailable,
}

/// The variables for the front end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reading {
    /// None were asked for, or none will come.
    Nothing,
    /// Those of the stop at which the program stands now. They can be of an earlier view while the
    /// ones for the newest one are on their way; every array says itself where it begins.
    Current(Arc<Values>),
    /// They have not come yet.
    Awaited {
        /// The program went on after the last answer, or the variables became visible. Going on
        /// again before an answer came does not change this.
        since: Instant,
        /// What was shown last. **Not** what the variables are now.
        last: Option<Arc<Values>>,
    },
    /// They could not be read at this stop.
    Failed,
}

/// What a session and its handle share about the variables. Whoever changes it holds the lock only
/// for that; the threads of the pipes wait on `changed`.
#[derive(Debug, Default)]
pub(super) struct ValueStore {
    inner: Mutex<Inner>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Inner {
    view: ValuesView,
    /// Counts the views. The first one, which shows nothing, has 0.
    number: u64,
    run: Option<Run>,
    revision: u64,
}

#[derive(Debug)]
struct Run {
    generation: ExecutionGeneration,
    status: ValuesStatus,
    /// The number of the last stop that GDB told of.
    stop: u64,
    reading: Reading,
    /// The view for which an answer came at this stop.
    answered: Option<u64>,
}

impl ValueStore {
    /// Nothing in here can be left half changed by a panic.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` while no run has variables: between two runs, and on systems without them.
    pub(super) fn snapshot(&self) -> Option<ValuesSnapshot> {
        let inner = self.lock();
        let run = inner.run.as_ref()?;
        Some(ValuesSnapshot {
            generation: run.generation,
            revision: inner.revision,
            status: run.status,
            reading: run.reading.clone(),
            is_answered: run.answered == Some(inner.number),
        })
    }

    /// What the front end shows from now on, also in later runs. The same as before asks for
    /// nothing.
    pub(super) fn show(&self, view: ValuesView, now: Instant) {
        let mut inner = self.lock();
        if inner.view == view {
            return;
        }
        let was_visible = inner.view.is_visible;
        let is_visible = view.is_visible;
        inner.view = view;
        inner.number += 1;
        if let Some(run) = &mut inner.run
            && was_visible != is_visible
            && !matches!(run.reading, Reading::Current(_))
        {
            run.reading = run.nothing_yet(is_visible, now);
            inner.revision += 1;
        }
        drop(inner);
        self.changed.notify_all();
    }

    /// The run `generation` begins: nothing of the one before counts any more.
    pub(super) fn begin(self: &Arc<Self>, generation: ExecutionGeneration, now: Instant) -> Feed {
        self.replace(generation, ValuesStatus::Connecting, now);
        Feed {
            store: Arc::clone(self),
            generation,
        }
    }

    /// The run `generation` has no variables.
    pub(super) fn begin_without(&self, generation: ExecutionGeneration, now: Instant) {
        self.replace(generation, ValuesStatus::Unavailable, now);
    }

    fn replace(&self, generation: ExecutionGeneration, status: ValuesStatus, now: Instant) {
        let mut run = Run {
            generation,
            status,
            stop: 0,
            reading: Reading::Nothing,
            answered: None,
        };
        let mut inner = self.lock();
        run.reading = run.nothing_yet(inner.view.is_visible, now);
        inner.run = Some(run);
        inner.revision += 1;
        drop(inner);
        self.changed.notify_all();
    }
}

impl Run {
    /// The reading before any answer.
    fn nothing_yet(&self, is_visible: bool, now: Instant) -> Reading {
        let may_come = !matches!(
            self.status,
            ValuesStatus::Exited | ValuesStatus::Unavailable
        );
        if is_visible && may_come {
            Reading::Awaited {
                since: now,
                last: None,
            }
        } else {
            Reading::Nothing
        }
    }

    /// What was read at the last stop is not what the variables are now.
    fn leave(&mut self, is_visible: bool, now: Instant) {
        self.reading = match std::mem::replace(&mut self.reading, Reading::Nothing) {
            Reading::Current(values) if is_visible => Reading::Awaited {
                since: now,
                last: Some(values),
            },
            awaited @ Reading::Awaited { .. } => awaited,
            _ => self.nothing_yet(is_visible, now),
        };
        self.answered = None;
    }

    fn end(&mut self, status: ValuesStatus) {
        self.status = status;
        self.reading = Reading::Nothing;
        self.answered = None;
    }

    /// Whether anything can still come.
    fn is_open(&self) -> bool {
        !matches!(self.status, ValuesStatus::Unavailable)
    }
}

/// How the pipes of one run reach the store. Once another run has begun, it changes nothing.
#[derive(Debug, Clone)]
pub(super) struct Feed {
    store: Arc<ValueStore>,
    generation: ExecutionGeneration,
}

impl Feed {
    fn change(&self, change: impl FnOnce(&mut Run, &ValuesView, u64) -> bool) {
        let mut inner = self.store.lock();
        let Inner {
            view,
            number,
            run: Some(run),
            revision,
        } = &mut *inner
        else {
            return;
        };
        if run.generation == self.generation && change(run, view, *number) {
            *revision += 1;
            drop(inner);
            self.store.changed.notify_all();
        }
    }

    /// GDB, and nobody else, opened the pipes.
    pub(super) fn admit(&self) {
        self.change(|run, _, _| {
            let is_new = run.status == ValuesStatus::Connecting;
            if is_new {
                run.status = ValuesStatus::Running;
            }
            is_new
        });
    }

    /// Nothing more comes from the pipes, or nothing of it can be used. After the end of the
    /// program that is as it should be.
    pub(super) fn fail(&self) {
        self.change(|run, _, _| {
            let is_new = !matches!(run.status, ValuesStatus::Exited | ValuesStatus::Unavailable);
            if is_new {
                run.end(ValuesStatus::Unavailable);
            }
            is_new
        });
    }

    /// The run is over for atc.
    pub(super) fn end(&self) {
        let mut inner = self.store.lock();
        let run = (inner.run).take_if(|run| run.generation == self.generation);
        inner.revision += u64::from(run.is_some());
        drop(inner);
        self.store.changed.notify_all();
    }

    /// Waits until it is known who opened the pipes. Whether it was GDB; also `false` once the run
    /// is over.
    pub(super) fn wait_until_admitted(&self) -> bool {
        self.wait(|run, _, _| match run.status {
            ValuesStatus::Connecting => None,
            _ => Some(()),
        })
        .is_some()
    }

    /// Waits for a view that is newer than `known`, or for any if that is `None`: its number and
    /// the line for GDB. `None` once nothing is to be sent any more.
    pub(super) fn next_view(&self, known: Option<u64>) -> Option<(u64, Vec<u8>)> {
        self.wait(|_, view, number| {
            (known != Some(number)).then(|| (number, view_line(view, number)))
        })
    }

    /// Waits until `look` finds something. `None` once the run is over or has no variables.
    fn wait<T>(&self, look: impl Fn(&Run, &ValuesView, u64) -> Option<T>) -> Option<T> {
        let mut inner = self.store.lock();
        loop {
            let run = (inner.run.as_ref())
                .filter(|run| run.generation == self.generation && run.is_open())?;
            if let Some(found) = look(run, &inner.view, inner.number) {
                return Some(found);
            }
            inner = self
                .store
                .changed
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Takes one line from GDB. An answer for another stop or for an earlier view is dropped.
    pub(super) fn take(&self, line: &[u8], now: Instant) -> Result<(), Broken> {
        let message = Message::read(line)?;
        let mut taken = Ok(());
        self.change(|run, view, number| {
            let is_visible = view.is_visible;
            let is_awaited = |run: &Run, of: Question| {
                matches!(run.status, ValuesStatus::Stopped(_))
                    && of
                        == Question {
                            stop: run.stop,
                            view: number,
                        }
            };
            match message {
                // GDB leaves out what is over by the time that it is sent, so the program can have
                // gone on several times since the last message.
                Message::Stopped(stop) if stop > run.stop => {
                    run.leave(is_visible, now);
                    run.status = ValuesStatus::Stopped(now);
                    run.stop = stop;
                }
                Message::Running(stop) if stop >= run.stop => {
                    run.leave(is_visible, now);
                    run.status = ValuesStatus::Running;
                    run.stop = stop;
                }
                Message::Exited(stop) if stop >= run.stop => {
                    run.end(ValuesStatus::Exited);
                    run.stop = stop;
                }
                Message::Values(answer) if is_awaited(run, answer.of) => {
                    run.reading = Reading::Current(Arc::new(answer.values));
                    run.answered = Some(number);
                }
                Message::Failed(of) if is_awaited(run, of) => {
                    run.reading = Reading::Failed;
                    run.answered = Some(number);
                }
                Message::Values(_) | Message::Failed(_) => return false,
                _ => {
                    taken = Err(Broken);
                    return false;
                }
            }
            true
        });
        taken
    }
}

fn view_line(view: &ValuesView, number: u64) -> Vec<u8> {
    let ViewSize {
        rows,
        columns,
        width,
    } = view.size;
    let message = ViewMessage {
        view: number,
        visible: view.is_visible,
        selected: view.selected.as_ref(),
        positions: (view.positions.iter())
            .map(|(key, position)| (key, (position.row, position.column)))
            .collect(),
        rows,
        columns,
        board: width,
        text: width,
    };
    let mut line = serde_json::to_vec(&message).expect("numbers and strings serialize");
    line.push(b'\n');
    line
}

#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
