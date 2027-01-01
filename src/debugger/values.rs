//! The variables of the debugged program, for a screen that shows them.
//!
//! GDB reads them itself at every stop (`adapter/gdb_values.py`) and sends them to atc through a
//! pipe of the run (`platform/windows/values_pipe.rs`), past the editor. This module has what both
//! sides say to each other, and [`ValueStore`], which keeps what may be shown now. The front end
//! says what it shows ([`ValuesView`]) and looks at the store ([`ValuesSnapshot`]) whenever it
//! draws; nothing waits for it, and nothing else of a session depends on this.
//!
//! **An old value is never given for a new one.** Every run has pipes of its own, GDB counts the
//! stops of a run, and atc counts the views. An answer has both numbers ([`Question`]). It counts
//! only for the stop at which the program stands now, for a view that was asked for since the
//! variables are visible, and if none for a newer view came before it. Whoever moves an array again
//! and again so sees what comes meanwhile; every answer says itself what part of an array it has.
//! What was shown before stays available until an answer comes ([`Reading::Awaited`]), with the moment
//! from which it is awaited, so that the front end can keep it for a moment instead of flickering.
//!
//! What comes through the pipe is checked completely before any of it counts ([`Feed::take`]). A
//! message that is not valid ends the variables of that run, and nothing else.
//!
//! Only Windows has this. Elsewhere no run ever begins in the store.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::RangeInclusive;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use unicode_width::UnicodeWidthStr;

use super::types::ExecutionGeneration;

/// The most bytes of one message, in both directions (`MAX_LINE` in `values_core.py`).
pub(super) const MAX_LINE: usize = 1024 * 1024;

/// The most characters of a key (`MAX_CELL_TEXT` in `values_core.py`).
const MAX_KEY: usize = 24;

/// What stands for a character of a board that could move the others: a control character, one that
/// is not ASCII, or one that the program has not written yet.
pub(crate) const HIDDEN: char = '·';

// ---------------------------------------------------------------------------------------------
// What is shown.

/// Tells a variable from every other one that is there at the same time: its function, how many
/// blocks lie around it, and its name. It stays the same at every stop and in every run, also when
/// the code around it changes. Two blocks of a function that lie one behind the other can have a
/// variable with the same key; [`Variable::block`] tells them apart.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct VariableKey(String);

/// Tells a function from every other one of the program.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct FunctionKey(String);

#[cfg(test)]
impl VariableKey {
    pub(crate) fn of(text: &str) -> Self {
        Self(text.into())
    }
}

#[cfg(test)]
impl FunctionKey {
    pub(crate) fn of(text: &str) -> Self {
        Self(text.into())
    }
}

/// Which part of an array is asked for, counted from 0. An array with one dimension has only
/// columns. One whose rows are strings has a column for each character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArrayPart {
    pub(crate) row: u64,
    pub(crate) rows: u16,
    /// `None` is where the array begins as long as nobody moved it to the side ([`first_column`]).
    /// Only its type tells where that is, and GDB knows it before atc does.
    pub(crate) column: Option<u64>,
}

impl ArrayPart {
    /// The most rows of one array (`MAX_ROWS` in `values_core.py`).
    pub(crate) const MAX_ROWS: u16 = 1000;
}

impl Default for ArrayPart {
    /// What comes of an array that nothing is said about.
    fn default() -> Self {
        Self {
            row: 0,
            rows: ViewSize::ROWS,
            column: None,
        }
    }
}

/// From where on GDB reads `most` elements of `length` if they are asked for from `first` on: those
/// at the end if there are not that many behind it (`part` in `values_core.py`).
pub(crate) fn start_of(first: u64, length: u64, most: u16) -> u64 {
    first.min(length.saturating_sub(most.into()))
}

/// What [`ArrayPart::column`] stands for, before [`start_of`] looks at the length (`part` in
/// `values_core.py`). A bitset begins at its bit 0, which is the last one on the screen, and
/// everything else at its first element.
pub(crate) fn first_column(column: Option<u64>, is_bits: bool) -> u64 {
    column.unwrap_or(if is_bits { u64::MAX } else { 0 })
}

/// What the front end wants of the variables: what it shows at the moment, and what it can show in a
/// moment. GDB reads nothing while they are not visible, and never more than this.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ValuesView {
    pub(crate) is_visible: bool,
    /// The arrays that are read before all others, so that they are there whatever else there is.
    pub(crate) order: Vec<VariableKey>,
    /// Those of which only the size comes.
    pub(crate) folded: BTreeSet<VariableKey>,
    /// Those of which only the number of variables comes.
    pub(crate) folded_functions: BTreeSet<FunctionKey>,
    /// What is on the screen: the first row of each array, and how many. GDB goes far into a `set` for
    /// nothing else, and reads these first.
    pub(crate) seen: BTreeMap<VariableKey, (u64, u16)>,
    /// [`ArrayPart::default`] for all that are not in it.
    pub(crate) parts: BTreeMap<VariableKey, ArrayPart>,
    pub(crate) size: ViewSize,
}

/// How much of each value is read, whatever part of it that is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ViewSize {
    /// The elements of a row.
    columns: u16,
    /// The characters of a row of a board, and those of a value that is no array.
    width: u16,
}

impl ViewSize {
    /// The rows of an array as long as nobody makes it higher.
    pub(crate) const ROWS: u16 = 5;
    pub(crate) const MAX_COLUMNS: u16 = 200;

    /// What fits in an area with this width: an element of an array has 3 columns with what stands
    /// between it and the next one, or more, and one of a board has one.
    pub(crate) fn of_area(width: u16) -> Self {
        Self {
            columns: (width / 3 + 1).min(Self::MAX_COLUMNS),
            width,
        }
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
    pub(crate) key: FunctionKey,
    /// As GDB calls it, with its parameters. A long one is cut off.
    pub(crate) name: String,
    #[serde(rename = "main")]
    pub(crate) is_main: bool,
    /// How many variables it has, if none of them came because it is folded.
    pub(crate) folded: Option<u64>,
    /// Those that are declared by now: arguments first, then from the outermost block inwards.
    pub(crate) variables: Vec<Variable>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Variable {
    pub(crate) key: VariableKey,
    /// The place of its block in the code of the function.
    pub(crate) block: String,
    pub(crate) name: String,
    pub(crate) value: Shown,
    /// Only what is open has some.
    #[serde(default)]
    pub(crate) marks: Marks,
}

/// What an array tells of itself besides its elements. These are always in the order of the screen:
/// the top of a stack is the first one of them, and the last bit of a bitset, too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub(crate) struct Marks {
    /// There is a `priority_queue` in it, whose elements are in the order of its heap.
    #[serde(rename = "heap")]
    pub(crate) is_heap: bool,
    /// Each row is a `bitset`.
    #[serde(rename = "bits")]
    pub(crate) is_bits: bool,
    /// The rows are in a `stack`.
    #[serde(rename = "stackedRows")]
    pub(crate) has_stacked_rows: bool,
    /// Each row is a `stack`, or the only one is.
    #[serde(rename = "stackedColumns")]
    pub(crate) has_stacked_columns: bool,
    /// It is a `map`: the first thing before a row is its key, and not its number.
    #[serde(rename = "keys")]
    pub(crate) has_keys: bool,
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
        /// Why there are no cells, if that is not because there are no elements.
        #[serde(default)]
        missing: Option<Missing>,
    },
    /// The same with characters and without anything between them: a `bitset`, and an array of
    /// `char` whose type tells its length. As in a [`Self::Board`].
    Line {
        length: u64,
        first: u64,
        text: String,
    },
    /// An array with 2 dimensions or more.
    Table {
        /// Of its elements.
        kind: Kind,
        array: Rows<Vec<String>>,
    },
    /// Rows of characters without anything between them: a `vector<string>`, and an array whose
    /// rows are `vector<char>` or a `bitset`. All of them are ASCII or [`HIDDEN`], one for each byte
    /// or bit.
    Board(Rows<String>),
    /// An array that is folded: how many elements it has, and how many each of them has if it is one
    /// itself. That is `None` if they differ or if nobody looked.
    Folded(Vec<Option<u64>>),
    /// Another answer at the same stop has it, or says why it cannot come.
    Coming(Space),
    /// A type that is not read at all.
    Unsupported,
    /// It cannot be read.
    Unreadable,
    /// It did not fit in what one reading takes, for its size or for its time. What is asked for
    /// first ([`ValuesView::order`]) is mostly there.
    LimitExceeded,
}

/// The place of a value that is coming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Space {
    /// Side by side with others, as [`Shown::One`].
    One,
    /// On lines of its own, as an array.
    Array,
    /// The same as [`Self::One`], and it was so wide before it was coming.
    #[serde(skip)]
    Width(usize),
    /// The same as [`Self::Array`], and it had so many rows.
    #[serde(skip)]
    Rows(u64),
}

/// Why a part of an array is not there, if it is neither that it cannot be read nor that nobody asked
/// for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Missing {
    /// As [`Shown::Coming`].
    Coming,
    /// As [`Shown::LimitExceeded`].
    LimitExceeded,
}

/// What stands before a row for one dimension of an array.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum Index {
    Number(u64),
    /// Of a `map`.
    Key(String),
    /// Nobody knows it yet, or there is none: the key before it has no rows.
    Nothing(()),
}

impl fmt::Display for Index {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(index) => index.fmt(formatter),
            Self::Key(text) => text.fmt(formatter),
            Self::Nothing(()) => Ok(()),
        }
    }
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
    /// Or a `tuple`.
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
    /// How many elements the longest row has: of the whole array, or of `rows` if there are too many
    /// to look at.
    pub(crate) longest: u64,
    /// The first element in the cells of every row, and how many were read of each that has them.
    pub(crate) column: u64,
    pub(crate) columns: u64,
    pub(crate) rows: Vec<Row<Cells>>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Row<Cells> {
    /// The index in every dimension but the innermost one.
    #[serde(rename = "at")]
    pub(crate) indices: Vec<Index>,
    /// `None` if it cannot be read, or if it is `missing`.
    pub(crate) content: Option<RowContent<Cells>>,
    #[serde(default)]
    pub(crate) missing: Option<Missing>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RowContent<Cells> {
    /// How many elements the row has. If it has some but no cells, it ends before the part that was
    /// read.
    pub(crate) length: u64,
    pub(crate) cells: Cells,
}

// ---------------------------------------------------------------------------------------------
// The messages.

/// Something that GDB never writes.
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
    /// There can be several ones for the same question: what is coming in one is in another one.
    Values(Answer),
    /// What was asked for could not be read.
    Failed(Question),
    /// GDB is still at work at that stop. It says so about once in a second.
    Working(u64),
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
pub(crate) struct Question {
    /// The number of the stop in its run.
    pub(crate) stop: u64,
    /// The number of the view in its session.
    pub(crate) view: u64,
}

/// A line to GDB: `View` in `values_core.py`.
#[derive(Debug, Serialize)]
struct ViewMessage<'a> {
    view: u64,
    visible: bool,
    order: &'a [VariableKey],
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    seen: &'a BTreeMap<VariableKey, (u64, u16)>,
    folded: Vec<&'a str>,
    /// The first row, how many of them, and the first column if it is known.
    parts: BTreeMap<&'a VariableKey, (u64, u16, Option<u64>)>,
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
    pub(crate) fn find(&self, key: &VariableKey) -> Option<&Variable> {
        let mut variables = self.functions.iter().flat_map(|it| &it.variables);
        variables.find(|variable| variable.key == *key)
    }

    /// Refuses numbers that do not fit together, so that whoever draws can count with them, and
    /// makes every text safe for a terminal. GDB does the second as well.
    fn check(&mut self) -> Result<(), Broken> {
        for function in &mut self.functions {
            make_safe(&mut function.name);
            if function.folded.is_some() && !function.variables.is_empty() {
                return Err(Broken);
            }
            for variable in &mut function.variables {
                make_safe(&mut variable.name);
                match &mut variable.value {
                    Shown::One { text, .. } => make_safe(text),
                    Shown::Row {
                        length,
                        first,
                        cells,
                        missing,
                        ..
                    } => {
                        if missing.is_some() && !cells.is_empty() {
                            return Err(Broken);
                        }
                        check_part(*first, cells.len(), *length)?;
                        cells.iter_mut().for_each(make_safe);
                    }
                    Shown::Line {
                        length,
                        first,
                        text,
                    } => {
                        check_part(*first, text.chars().count(), *length)?;
                        *text = text.chars().map(drawn).collect();
                    }
                    Shown::Table { array, .. } => {
                        array.check(Vec::len)?;
                        array.make_keys_safe();
                        for cells in array.cells() {
                            cells.iter_mut().for_each(make_safe);
                        }
                    }
                    Shown::Board(array) => {
                        array.check(|cells| cells.chars().count())?;
                        array.make_keys_safe();
                        for cells in array.cells() {
                            *cells = cells.chars().map(drawn).collect();
                        }
                    }
                    Shown::Folded(lengths) => {
                        if !matches!(lengths[..], [Some(_)] | [Some(_), _]) {
                            return Err(Broken);
                        }
                    }
                    Shown::Coming(_)
                    | Shown::Unsupported
                    | Shown::Unreadable
                    | Shown::LimitExceeded => {}
                }
            }
        }
        Ok(())
    }

    /// What is coming gets as much room as it had in `last`, so that nothing around it moves. **Only
    /// sizes are taken from there, and never a value.**
    pub(crate) fn keep_sizes(&mut self, last: &Self) {
        fn size(value: &Shown) -> (u64, u64) {
            match value {
                Shown::Table { array, .. } => (array.longest, array.columns),
                Shown::Board(array) => (array.longest, array.columns),
                _ => (0, 0),
            }
        }
        for variable in self.functions.iter_mut().flat_map(|it| &mut it.variables) {
            let Some(Variable { value: before, .. }) = last.find(&variable.key) else {
                continue;
            };
            match &mut variable.value {
                // Another variable can have the same key now, and stand somewhere else.
                Shown::Coming(space) => match (*space, before) {
                    (Space::One, Shown::Coming(known @ Space::Width(_)))
                    | (Space::Array, Shown::Coming(known @ Space::Rows(_))) => *space = *known,
                    (Space::One, Shown::One { text, .. }) => *space = Space::Width(text.width()),
                    (Space::Array, Shown::Table { array, .. }) => *space = Space::Rows(array.total),
                    (Space::Array, Shown::Board(array)) => *space = Space::Rows(array.total),
                    _ => {}
                },
                Shown::Table { array, .. } if array.is_coming() => array.keep_size(size(before)),
                Shown::Board(array) if array.is_coming() => array.keep_size(size(before)),
                _ => {}
            }
        }
    }
}

impl<Cells> Rows<Cells> {
    fn check(&self, count: impl Fn(&Cells) -> usize) -> Result<(), Broken> {
        check_part(self.first, self.rows.len(), self.total)?;
        let end = (self.column.checked_add(self.columns)).filter(|end| *end <= self.longest);
        let end = end.ok_or(Broken)?;
        for row in &self.rows {
            if row.content.is_some() && row.missing.is_some() {
                return Err(Broken);
            }
            let is_long =
                |index: &Index| matches!(index, Index::Key(text) if text.chars().count() > MAX_KEY);
            if row.indices.iter().any(is_long) {
                return Err(Broken);
            }
            if let Some(RowContent { length, cells }) = &row.content {
                // All that it has of the part that was read.
                let expected = end.min(*length).saturating_sub(self.column);
                if *length > self.longest || count(cells) as u64 != expected {
                    return Err(Broken);
                }
            }
        }
        if (self.total == 0) != self.rows.is_empty() {
            return Err(Broken);
        }
        // Every row has as many indices, and one at least.
        let dimensions = self.rows.first().map_or(1, |row| row.indices.len());
        let is_even = (self.rows.iter()).all(|row| row.indices.len() == dimensions);
        (dimensions > 0 && is_even).then_some(()).ok_or(Broken)
    }

    /// As long as a row is coming nobody knows the longest one, and the others could be too short for
    /// the place to which the user moved them. So it is at least as long as the one before, `longest`,
    /// of which so many `columns` were read.
    fn keep_size(&mut self, (longest, columns): (u64, u64)) {
        // Then the rows that are here have nothing behind what was read.
        let is_read = self.column + self.columns == self.longest;
        self.longest = self.longest.max(longest);
        if is_read {
            self.columns = self.columns.max(columns.min(self.longest - self.column));
        }
    }

    /// Whether one of the rows is coming.
    fn is_coming(&self) -> bool {
        (self.rows.iter()).any(|row| row.missing == Some(Missing::Coming))
    }

    fn make_keys_safe(&mut self) {
        for index in self.rows.iter_mut().flat_map(|row| &mut row.indices) {
            if let Index::Key(text) = index {
                make_safe(text);
            }
        }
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
    /// What the values in `reading` were the answer to, if it has any.
    pub(crate) answer_to: Option<Question>,
    /// The program stands, and what came is for the newest view. More can come for it only as far as
    /// the values say so themselves ([`Shown::Coming`]).
    pub(crate) is_answered: bool,
    /// When GDB told something last, also if it was only that it is at work.
    pub(crate) heard_at: Instant,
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

impl Reading {
    /// The values that came last, whether they are old by now or not.
    pub(crate) fn last(&self) -> Option<&Values> {
        match self {
            Self::Current(values)
            | Self::Awaited {
                last: Some(values), ..
            } => Some(values),
            Self::Nothing | Self::Awaited { last: None, .. } | Self::Failed => None,
        }
    }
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
    /// The one with which the variables became visible last. What was asked for before does not count.
    visible_since: u64,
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
    /// What the values in `reading` are for.
    answer_to: Option<Question>,
    /// The view for which an answer came at this stop, the newest one of them.
    answered: Option<u64>,
    heard_at: Instant,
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
            answer_to: run.answer_to,
            is_answered: run.answered == Some(inner.number),
            heard_at: run.heard_at,
        })
    }

    /// What the front end wants from now on, also in later runs. The same as before asks for nothing.
    /// Returns the number of the view, with which its answer comes.
    pub(super) fn show(&self, view: ValuesView, now: Instant) -> u64 {
        let mut inner = self.lock();
        if inner.view == view {
            return inner.number;
        }
        let was_visible = inner.view.is_visible;
        let is_visible = view.is_visible;
        inner.view = view;
        inner.number += 1;
        let number = inner.number;
        if !was_visible && is_visible {
            inner.visible_since = number;
        }
        if let Some(run) = &mut inner.run
            && was_visible != is_visible
            && !matches!(run.reading, Reading::Current(_))
        {
            run.set(run.nothing_yet(is_visible, now), None);
            inner.revision += 1;
        }
        drop(inner);
        self.changed.notify_all();
        number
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
            answer_to: None,
            answered: None,
            heard_at: now,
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
    fn set(&mut self, reading: Reading, answer_to: Option<Question>) {
        self.reading = reading;
        self.answer_to = answer_to;
    }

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
        self.answered = None;
        match std::mem::replace(&mut self.reading, Reading::Nothing) {
            Reading::Current(values) if is_visible => {
                self.reading = Reading::Awaited {
                    since: now,
                    last: Some(values),
                };
            }
            awaited @ Reading::Awaited { .. } => self.reading = awaited,
            _ => self.set(self.nothing_yet(is_visible, now), None),
        }
    }

    fn end(&mut self, status: ValuesStatus) {
        self.status = status;
        self.set(Reading::Nothing, None);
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
    /// `change` gets the views of which an answer counts, none while the variables are not visible,
    /// and returns whether it changed anything.
    fn change(&self, change: impl FnOnce(&mut Run, Option<RangeInclusive<u64>>) -> bool) {
        let mut inner = self.store.lock();
        let Inner {
            view,
            number,
            visible_since,
            run: Some(run),
            revision,
        } = &mut *inner
        else {
            return;
        };
        let views = view.is_visible.then_some(*visible_since..=*number);
        if run.generation == self.generation && change(run, views) {
            *revision += 1;
            drop(inner);
            self.store.changed.notify_all();
        }
    }

    /// GDB, and nobody else, opened the pipes.
    pub(super) fn admit(&self) {
        self.change(|run, _| {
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
        self.change(|run, _| {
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

    /// Takes one line from GDB. An answer is dropped if it is for another stop, for a view from before
    /// the variables became visible, or for an older one than an answer that came at this stop.
    pub(super) fn take(&self, line: &[u8], now: Instant) -> Result<(), Broken> {
        let message = Message::read(line)?;
        let mut taken = Ok(());
        self.change(|run, views| {
            let is_visible = views.is_some();
            let is_awaited = |run: &Run, of: Question| {
                matches!(run.status, ValuesStatus::Stopped(_))
                    && of.stop == run.stop
                    && views.as_ref().is_some_and(|views| views.contains(&of.view))
                    && run.answered.is_none_or(|answered| answered <= of.view)
            };
            // One that is about another stop is late, and that is no mistake.
            if !matches!(message, Message::Working(stop) if stop != run.stop) {
                run.heard_at = now;
            }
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
                Message::Values(Answer { of, mut values }) if is_awaited(run, of) => {
                    if let Some(last) = run.reading.last() {
                        values.keep_sizes(last);
                    }
                    run.set(Reading::Current(Arc::new(values)), Some(of));
                    run.answered = Some(of.view);
                }
                Message::Failed(of) if is_awaited(run, of) => {
                    run.set(Reading::Failed, None);
                    run.answered = Some(of.view);
                }
                Message::Values(_) | Message::Failed(_) | Message::Working(_) => return false,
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
    let ViewSize { columns, width } = view.size;
    let functions = view.folded_functions.iter().map(|key| &*key.0);
    let message = ViewMessage {
        view: number,
        visible: view.is_visible,
        order: &view.order,
        seen: &view.seen,
        // No function has the key of a variable.
        folded: (functions.chain(view.folded.iter().map(|key| &*key.0))).collect(),
        parts: (view.parts.iter())
            .map(|(key, part)| (key, (part.row, part.rows, part.column)))
            .collect(),
        rows: ViewSize::ROWS,
        columns,
        board: width,
        text: width,
    };
    let mut line = serde_json::to_vec(&message).expect("numbers and strings serialize");
    line.push(b'\n');
    line
}

#[cfg(test)]
#[path = "values_asking_tests.rs"]
pub(super) mod asking;
#[cfg(test)]
#[path = "values_tests.rs"]
mod tests;
