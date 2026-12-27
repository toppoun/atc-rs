//! The variables as one long page: where on it everything is, which part of it is on the screen, and
//! what the user chose to see.
//!
//! [`Plan`] is made from the lengths alone, so it takes the same time for 5 rows and for 1000, and
//! the keys and the mouse need nothing else. What the lines look like is the matter of `layout`.
//!
//! **Only the user moves the page.** What is kept is the variable at the top of the screen and which
//! of its lines that is ([`Anchor`]), and not the number of a line. So it stays there while other
//! variables above it come, go, and get longer, and it is there again after it was gone.
//!
//! An array can be higher than the screen. While its rows are at the top of the screen, its name is
//! over the first of them ([`Screen`]), so that whoever is in the middle of it can still fold it.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use unicode_width::UnicodeWidthStr;

use crate::debugger::{
    Function, FunctionKey, Kind, Shown, Values, Variable, VariableKey, ViewSize,
};

/// Before everything in a function, and as wide as [`super::layout::FOLDED`].
pub(super) const INDENT: usize = 2;
/// Between two variables on one line.
pub(super) const GAP: usize = 4;
pub(super) const UNSUPPORTED: &str = " (unsupported)";

/// How many variables an [`Anchor`] remembers of those behind it.
const AFTER: usize = 16;

/// The room for the lines of the variables.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Room {
    pub(super) width: usize,
    pub(super) height: usize,
}

/// What the user chose to see of the variables of one source.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct State {
    /// The array that the keys move, also while it is not there.
    pub(super) selected: Option<VariableKey>,
    /// Those that do not look as in the beginning.
    arrays: BTreeMap<VariableKey, ArrayState>,
    folded_functions: BTreeSet<FunctionKey>,
    /// What is at the top of the screen. `None` is the start of the page.
    anchor: Option<Anchor>,
    /// The same when an array was folded in the middle of which the screen was.
    before: BTreeMap<VariableKey, Anchor>,
}

/// What the user chose for one array. It can be shorter than that at the moment.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct ArrayState {
    pub(super) is_folded: bool,
    pub(super) height: Height,
    /// The first row on the page.
    pub(super) row: u64,
    pub(super) column: Column,
    pub(super) kept: Option<Kept>,
}

/// How many rows an array has on the page, of those that it has.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Height {
    /// Those of the beginning.
    #[default]
    First,
    /// The user moved its lower edge. It is never higher than that, also when it gets more rows.
    Set(u64),
    /// All of them, however many it gets.
    All,
}

impl Height {
    /// The most that it can have.
    pub(super) fn most(self) -> u64 {
        match self {
            Self::First => ViewSize::ROWS.into(),
            Self::Set(rows) => rows.max(1),
            Self::All => u64::MAX,
        }
    }

    pub(super) fn of(self, total: u64) -> u64 {
        self.most().min(total)
    }
}

/// Where the visible part of each row is. How many elements that are is known only once they are
/// there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    /// From this element on, or up to the last one if there are not enough behind it.
    From(u64),
    /// Up to the one before this, or up to the last one.
    Until(u64),
}

impl Column {
    pub(super) const LAST: Self = Self::Until(u64::MAX);
}

impl Default for Column {
    fn default() -> Self {
        Self::From(0)
    }
}

/// The first column that was visible when the rows began to move up or down. It stays the first one
/// although the columns get wider and narrower with the rows, until the user moves the array to the
/// side. So there can be free room at the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Kept {
    first: u64,
    /// Only for this width of the area.
    width: usize,
    /// Only while the longest row has so many elements: the array was too short for the place that
    /// the user wants.
    length: Option<u64>,
}

/// Which element is the first visible one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Start {
    Wanted(Column),
    /// This one, also if there is room for others before it.
    Kept(u64),
}

impl ArrayState {
    /// The user moves it to the side.
    pub(super) fn set_column(&mut self, column: Column) {
        self.column = column;
        self.kept = None;
    }

    /// `first` is the first visible column, of rows with up to `length` elements.
    pub(super) fn keep(&mut self, first: u64, length: u64, width: usize) {
        // From the start there is never room for others before it.
        let is_at_start = self.column == Column::default();
        if !is_at_start && matches!(self.start(length, width), Start::Wanted(_)) {
            let is_there = match self.column {
                Column::From(column) => column < length,
                Column::Until(end) => end <= length,
            };
            self.kept = Some(Kept {
                first,
                width,
                length: (!is_there).then_some(length),
            });
        }
    }

    /// `length` is that of the longest row, and `width` that of the area.
    pub(super) fn start(&self, length: u64, width: usize) -> Start {
        let kept = self.kept.filter(|kept| {
            kept.width == width
                && kept.first < length
                && match (kept.length, self.column) {
                    (Some(of), _) => of == length,
                    (None, Column::From(column)) => column < length,
                    (None, Column::Until(end)) => end <= length,
                }
        });
        kept.map_or(Start::Wanted(self.column), |kept| Start::Kept(kept.first))
    }
}

impl Start {
    /// The first of the `most` elements that GDB is asked for.
    pub(super) fn first(self, most: u16) -> u64 {
        match self {
            Self::Kept(first) | Self::Wanted(Column::From(first)) => first,
            // There is never room for all that are asked for. So the last ones can be behind the
            // end, where narrow elements fill what is left of the room.
            Self::Wanted(Column::Until(end)) => {
                let before = most - most.saturating_sub(2).min(3);
                end.saturating_sub(before.into())
            }
        }
    }
}

/// A place on the page that stays the same while lines above it come and go.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Anchor {
    block: BlockKey,
    at: At,
    /// What stood behind it, for when it is gone.
    after: Vec<BlockKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// Counted from the first line of the block.
    Line(usize),
    /// The first row that is visible. That is the one below the name if this is over the rows.
    Row(u64),
    /// The same if it is the last one of a high array. Its name is gone from the screen then.
    LastRow(u64),
    /// Counted from the line behind the last row.
    End(usize),
}

impl State {
    pub(super) fn array(&self, key: &VariableKey) -> ArrayState {
        self.arrays.get(key).copied().unwrap_or_default()
    }

    /// Those that do not look as in the beginning, whether they are there or not.
    pub(super) fn arrays(&self) -> impl Iterator<Item = (&VariableKey, ArrayState)> {
        self.arrays.iter().map(|(key, array)| (key, *array))
    }

    pub(super) fn folded(&self) -> BTreeSet<VariableKey> {
        let folded = self.arrays.iter().filter(|(_, array)| array.is_folded);
        folded.map(|(key, _)| key.clone()).collect()
    }

    pub(super) fn folded_functions(&self) -> &BTreeSet<FunctionKey> {
        &self.folded_functions
    }

    /// Without a look at the page: only for what cannot move it.
    pub(super) fn set_array(&mut self, key: &VariableKey, array: ArrayState) {
        if array == ArrayState::default() {
            self.arrays.remove(key);
        } else {
            self.arrays.insert(key.clone(), array);
        }
    }

    /// The first line of the page that is on the screen.
    pub(super) fn scroll(&self, plan: &Plan<'_>) -> usize {
        self.anchor
            .as_ref()
            .map_or(0, |anchor| plan.line_of(anchor))
    }

    pub(super) fn scroll_to(&mut self, plan: &Plan<'_>, line: usize) {
        self.anchor = plan.anchor(line);
    }

    /// Changes how an array looks, with the line `line` of the page at the top of the screen then.
    fn change_array(
        &mut self,
        values: &Values,
        room: Room,
        key: &VariableKey,
        line: usize,
        change: impl FnOnce(&mut ArrayState),
    ) {
        let mut array = self.array(key);
        change(&mut array);
        self.set_array(key, array);
        self.scroll_to(&Plan::new(values, self, room), line);
    }

    /// `row` comes to the place of the first row of the array that was visible at `from`. The rows
    /// move below the name. Only where there are no more of them does the page move, by what is
    /// missing.
    pub(super) fn show_row(
        &mut self,
        values: &Values,
        room: Room,
        key: &VariableKey,
        row: u64,
        from: Place,
    ) {
        let plan = Plan::new(values, self, room);
        let Some(block) = plan.find_array(key).filter(|block| !block.rows.is_empty()) else {
            return;
        };
        let last = block.total - (block.rows.end - block.rows.start);
        let first = row.saturating_sub(from.rows).min(last);
        let more = i128::from(row) - i128::from(first + from.rows);
        let line = (block.start as i128 + from.lines as i128 + more).max(0);
        let line = usize::try_from(line).unwrap_or(usize::MAX);
        self.change_array(values, room, key, line, |array| array.row = first);
    }

    /// The array has the rows from `row` on, `rows` of them, and `line` is the first line of the
    /// screen. Below the last row there is nothing, so others come in above.
    pub(super) fn set_height(
        &mut self,
        values: &Values,
        room: Room,
        key: &VariableKey,
        (row, rows): (u64, u64),
        line: usize,
    ) {
        let total = (Plan::new(values, self, room).find_array(key)).map_or(0, |block| block.total);
        if total == 0 {
            return;
        }
        let rows = rows.clamp(1, total);
        self.change_array(values, room, key, line, |array| {
            array.height = Height::Set(rows);
            array.row = row.min(total - rows);
        });
    }

    /// All rows. Those that are visible stay where they are on the screen.
    pub(super) fn expand(&mut self, values: &Values, room: Room, key: &VariableKey) {
        let plan = Plan::new(values, self, room);
        let Some(block) = plan.find_array(key) else {
            return;
        };
        let line = self.scroll(&plan) + block.rows.start as usize;
        self.change_array(values, room, key, line, |array| {
            array.height = Height::All;
            array.row = 0;
        });
    }

    /// The first height, from the first row on that is visible. The name stays on the screen.
    pub(super) fn reset_height(&mut self, values: &Values, room: Room, key: &VariableKey) {
        let plan = Plan::new(values, self, room);
        let Some(block) = plan.find_array(key) else {
            return;
        };
        let screen = plan.screen(self);
        let seen = screen.rows(block);
        let row = if seen.is_empty() {
            block.rows.start
        } else {
            seen.start
        };
        let line = screen.lines.start.min(block.start);
        self.change_array(values, room, key, line, |array| {
            array.height = Height::First;
            array.row = row;
        });
    }

    /// Folds what is open, and opens what is folded: an array, or a function. The name stays where
    /// it is. An array that is opened again is where it was, also if that was in the middle of it.
    pub(super) fn toggle(&mut self, values: &Values, room: Room, block: &BlockKey) {
        match block {
            BlockKey::Variable(key) => {
                let plan = Plan::new(values, self, room);
                let Some(start) = plan.find(block).map(|block| block.start) else {
                    return;
                };
                let line = self.scroll(&plan);
                let before = self.anchor.clone().filter(|_| start < line);
                let is_folded = !self.array(key).is_folded;
                let line = if is_folded { line.min(start) } else { line };
                self.change_array(values, room, key, line, |array| array.is_folded = is_folded);
                if !is_folded {
                    if let Some(anchor) = self.before.remove(key) {
                        self.anchor = Some(anchor);
                    }
                } else if let Some(anchor) = before {
                    self.before.insert(key.clone(), anchor);
                }
            }
            BlockKey::Title(key) => {
                let line = self.scroll(&Plan::new(values, self, room));
                if !self.folded_functions.remove(key) {
                    self.folded_functions.insert(key.clone());
                }
                self.scroll_to(&Plan::new(values, self, room), line);
            }
            BlockKey::TooDeep | BlockKey::Short(_) | BlockKey::Unsupported(_) => {}
        }
    }
}

/// Tells a [`Block`] from the others, also at the next stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) enum BlockKey {
    TooDeep,
    Title(FunctionKey),
    Short(FunctionKey),
    Variable(VariableKey),
    Unsupported(FunctionKey),
}

/// Lines that belong together.
#[derive(Debug)]
pub(super) struct Block<'a> {
    pub(super) content: Content<'a>,
    pub(super) is_folded: bool,
    /// The first one on the page, and how many there are.
    pub(super) start: usize,
    pub(super) lines: usize,
    /// The rows that an open table has on the page, one in each line behind the first one. An empty
    /// line comes after them.
    pub(super) rows: Range<u64>,
    /// Of how many.
    pub(super) total: u64,
}

/// Where the rows of an array are on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    /// How many of its rows on the page are above the first one that is visible.
    pub(super) rows: u64,
    /// How many lines the screen begins below its name, or above it.
    pub(super) lines: isize,
}

/// The part of the page that is on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Screen {
    pub(super) lines: Range<usize>,
    /// Where the array begins whose name is over the first line.
    stuck: Option<usize>,
}

impl Screen {
    pub(super) fn has(&self, block: &Block<'_>) -> bool {
        block.is_in(&self.lines)
    }

    /// The name of the array is not where it is on the page, but over the first line.
    pub(super) fn is_stuck(&self, block: &Block<'_>) -> bool {
        self.stuck == Some(block.start)
    }

    /// The rows of an array that are visible.
    pub(super) fn rows(&self, block: &Block<'_>) -> Range<u64> {
        let first = self.lines.start + usize::from(self.is_stuck(block));
        block.rows_in(&(first..self.lines.end.max(first)))
    }

    /// Where the array is, also if none of its rows is visible.
    pub(super) fn place(&self, block: &Block<'_>) -> Place {
        let seen = self.rows(block);
        Place {
            rows: if seen.is_empty() {
                0
            } else {
                seen.start - block.rows.start
            },
            lines: self.lines.start as isize - block.start as isize,
        }
    }
}

#[derive(Debug)]
pub(super) enum Content<'a> {
    /// `main` could not be reached.
    TooDeep,
    /// The name of a function. If it is open, but was folded when its variables were read, there is
    /// a second line that says so.
    Title(&'a Function),
    /// `n = 4    m = 5`: which of them are on each line.
    Short(&'a Function, Vec<(&'a str, &'a str)>, Vec<Range<usize>>),
    Variable(&'a Variable),
    /// `adj, que (unsupported)`, as above.
    Unsupported(&'a Function, Vec<&'a str>, Vec<Range<usize>>),
}

impl Block<'_> {
    pub(super) fn key(&self) -> BlockKey {
        match &self.content {
            Content::TooDeep => BlockKey::TooDeep,
            Content::Title(function) => BlockKey::Title(function.key.clone()),
            Content::Short(function, ..) => BlockKey::Short(function.key.clone()),
            Content::Variable(variable) => BlockKey::Variable(variable.key.clone()),
            Content::Unsupported(function, ..) => BlockKey::Unsupported(function.key.clone()),
        }
    }

    fn is(&self, key: &BlockKey) -> bool {
        match (&self.content, key) {
            (Content::TooDeep, BlockKey::TooDeep) => true,
            (Content::Title(function), BlockKey::Title(key))
            | (Content::Short(function, ..), BlockKey::Short(key))
            | (Content::Unsupported(function, ..), BlockKey::Unsupported(key)) => {
                function.key == *key
            }
            (Content::Variable(variable), BlockKey::Variable(key)) => variable.key == *key,
            _ => false,
        }
    }

    /// The array that this is.
    pub(super) fn array(&self) -> Option<&Variable> {
        match self.content {
            Content::Variable(variable) if is_array(&variable.value) => Some(variable),
            _ => None,
        }
    }

    pub(super) fn end(&self) -> usize {
        self.start + self.lines
    }

    pub(super) fn is_in(&self, lines: &Range<usize>) -> bool {
        self.start < lines.end && lines.start < self.end()
    }

    /// Those of its rows that are in these lines of the page.
    pub(super) fn rows_in(&self, lines: &Range<usize>) -> Range<u64> {
        let first = self.start + 1;
        let end = first + (self.rows.end - self.rows.start) as usize;
        let from = lines.start.clamp(first, end);
        let to = lines.end.clamp(from, end);
        self.rows.start + (from - first) as u64..self.rows.start + (to - first) as u64
    }
}

/// Where everything is. This knows nothing of what a value looks like.
#[derive(Debug)]
pub(super) struct Plan<'a> {
    pub(super) blocks: Vec<Block<'a>>,
    /// How many there are in all.
    pub(super) lines: usize,
    room: Room,
    /// The next block needs no empty line before it.
    is_apart: bool,
}

impl<'a> Plan<'a> {
    pub(super) fn new(values: &'a Values, state: &State, room: Room) -> Self {
        let mut plan = Self {
            blocks: Vec::new(),
            lines: 0,
            room,
            is_apart: true,
        };
        if values.is_too_deep {
            plan.push(Content::TooDeep, false, 2);
        }
        // `main` stays at the top, whatever it calls.
        for function in values.functions.iter().rev() {
            plan.function(function, state);
        }
        plan
    }

    fn push(&mut self, content: Content<'a>, is_folded: bool, lines: usize) {
        self.blocks.push(Block {
            content,
            is_folded,
            start: self.lines,
            lines,
            rows: 0..0,
            total: 0,
        });
        self.lines += lines;
        self.is_apart = false;
    }

    /// An empty line, unless there is one already.
    fn part(&mut self) {
        if !self.is_apart {
            self.lines += 1;
        }
        self.is_apart = true;
    }

    fn function(&mut self, function: &'a Function, state: &State) {
        self.part();
        let is_folded = state.folded_functions.contains(&function.key);
        let is_missing = !is_folded && function.folded.is_some();
        self.push(
            Content::Title(function),
            is_folded,
            1 + usize::from(is_missing),
        );
        if is_folded {
            return;
        }
        // Nothing is between the name of the function and what comes first.
        self.is_apart = true;
        let Sorted {
            short,
            rows,
            unsupported,
        } = Sorted::of(function);
        let room = self.room.width.saturating_sub(INDENT);
        if !short.is_empty() {
            let widths = short
                .iter()
                .map(|(name, text)| name.width() + 3 + text.width());
            let lines = wrap(widths.map(|width| width.min(room)), GAP, room);
            let count = lines.len();
            self.push(Content::Short(function, short, lines), false, count);
        }
        // Lines of one variable each need nothing between them.
        let mut after_line = false;
        for variable in rows {
            // What was an array with this key can be something else now, which has nothing to fold.
            let is_folded = is_array(&variable.value) && state.array(&variable.key).is_folded;
            let is_line = !has_rows(&variable.value);
            if !(is_line && after_line) {
                self.part();
            }
            self.variable(variable, is_folded, state);
            after_line = is_line || is_folded;
        }
        if !unsupported.is_empty() {
            self.part();
            let last = unsupported.len() - 1;
            let widths = unsupported
                .iter()
                .enumerate()
                .map(|(at, name)| name.width() + if at == last { UNSUPPORTED.width() } else { 1 });
            let lines = wrap(widths, 1, room);
            let count = lines.len();
            self.push(
                Content::Unsupported(function, unsupported, lines),
                false,
                count,
            );
        }
    }

    fn variable(&mut self, variable: &'a Variable, is_folded: bool, state: &State) {
        let total = total_rows(&variable.value).filter(|total| *total > 0 && !is_folded);
        let Some(total) = total else {
            self.push(Content::Variable(variable), is_folded, 1);
            return;
        };
        let array = state.array(&variable.key);
        let count = array.height.of(total);
        let first = array.row.min(total - count);
        self.push(Content::Variable(variable), false, count as usize + 2);
        if let Some(block) = self.blocks.last_mut() {
            block.rows = first..first + count;
            block.total = total;
        }
        self.is_apart = true;
    }

    pub(super) fn find(&self, key: &BlockKey) -> Option<&Block<'a>> {
        self.blocks.iter().find(|block| block.is(key))
    }

    pub(super) fn find_array(&self, key: &VariableKey) -> Option<&Block<'a>> {
        let mut arrays = self.blocks.iter();
        arrays.find(|block| block.array().is_some_and(|array| array.key == *key))
    }

    /// The part that is on the screen now.
    pub(super) fn screen(&self, state: &State) -> Screen {
        let first = state.scroll(self);
        let last = self.blocks.iter().rfind(|block| block.start < first);
        let stuck = last.filter(|block| {
            // A row at least is below the name.
            self.is_high(block)
                && first < block.start + (block.rows.end - block.rows.start) as usize
        });
        Screen {
            lines: first..first + self.room.height,
            stuck: stuck.map(|block| block.start),
        }
    }

    /// An array that does not fit on the screen with its name, if there is room for more than that.
    fn is_high(&self, block: &Block<'_>) -> bool {
        !block.rows.is_empty() && block.lines > self.room.height && self.room.height > 1
    }

    /// The last line at which the screen can begin if the page has more than one screen.
    pub(super) fn max_scroll(&self) -> usize {
        self.lines.saturating_sub(self.room.height)
    }

    fn line_of(&self, anchor: &Anchor) -> usize {
        let found = (self.blocks.iter()).position(|block| block.is(&anchor.block));
        let line = found.map(|index| {
            let block = &self.blocks[index];
            let count = block.rows.end - block.rows.start;
            // With the empty lines behind it.
            let end = (self.blocks.get(index + 1)).map_or(self.lines, |next| next.start);
            let line = match anchor.at {
                At::Row(row) | At::LastRow(row) if count > 0 => {
                    let last = block.rows.end - 1;
                    let is_alone = matches!(anchor.at, At::LastRow(_)) && row >= last;
                    let has_name = usize::from(self.is_high(block) && !is_alone);
                    1 + (row.clamp(block.rows.start, last) - block.rows.start) as usize - has_name
                }
                At::Row(_) | At::LastRow(_) => 0,
                At::End(more) => 1 + count as usize + more,
                At::Line(line) => line,
            };
            (block.start + line).min(end - 1)
        });
        // It is gone: what came behind it, or the end.
        line.or_else(|| {
            let next = anchor.after.iter().find_map(|key| self.find(key))?;
            Some(next.start)
        })
        .unwrap_or(self.max_scroll())
    }

    fn anchor(&self, line: usize) -> Option<Anchor> {
        let line = line.min(self.lines.saturating_sub(1));
        if line == 0 {
            return None;
        }
        let index = self.blocks.iter().rposition(|block| block.start <= line)?;
        let block = &self.blocks[index];
        let below = line - block.start;
        let count = (block.rows.end - block.rows.start) as usize;
        let at = if below == 0 || count == 0 {
            At::Line(below)
        } else if self.is_high(block) && below < count {
            At::Row(block.rows.start + below as u64)
        } else if self.is_high(block) && below == count {
            At::LastRow(block.rows.end - 1)
        } else if below <= count {
            At::Row(block.rows.start + below as u64 - 1)
        } else {
            At::End(below - count - 1)
        };
        let after = self.blocks[index + 1..].iter().take(AFTER);
        Some(Anchor {
            block: block.key(),
            at,
            after: after.map(Block::key).collect(),
        })
    }
}

/// Which of `widths` stand on each line, as many as fit in `room`, with `gap` between two of them.
fn wrap(widths: impl Iterator<Item = usize>, gap: usize, room: usize) -> Vec<Range<usize>> {
    let mut lines: Vec<Range<usize>> = Vec::new();
    let mut used = 0;
    for (index, width) in widths.enumerate() {
        match lines.last_mut() {
            Some(line) if used + gap + width <= room => {
                line.end = index + 1;
                used += gap + width;
            }
            _ => {
                lines.push(index..index + 1);
                used = width;
            }
        }
    }
    lines
}

/// Whether it can be selected and folded.
fn is_array(value: &Shown) -> bool {
    match value {
        Shown::Row { .. }
        | Shown::Table { .. }
        | Shown::Board(_)
        | Shown::Folded(_)
        | Shown::LimitExceeded => true,
        Shown::One { .. } | Shown::Unsupported | Shown::Unreadable => false,
    }
}

/// The rows of an array with 2 dimensions or more, as far as they were counted.
pub(super) fn total_rows(value: &Shown) -> Option<u64> {
    match value {
        Shown::Table { array, .. } => Some(array.total),
        Shown::Board(array) => Some(array.total),
        _ => None,
    }
}

/// Whether it takes a line for each of its rows once it is open.
fn has_rows(value: &Shown) -> bool {
    match value {
        Shown::Folded(lengths) => lengths.len() > 1,
        _ => total_rows(value).is_some_and(|total| total > 0),
    }
}

/// The variables of a function in the order of the screen. In each part they keep the order in which
/// they come, so one of a loop is behind those that stay.
struct Sorted<'a> {
    /// Side by side.
    short: Vec<(&'a str, &'a str)>,
    /// One below the other.
    rows: Vec<&'a Variable>,
    unsupported: Vec<&'a str>,
}

impl<'a> Sorted<'a> {
    fn of(function: &'a Function) -> Self {
        let mut sorted = Self {
            short: Vec::new(),
            rows: Vec::new(),
            unsupported: Vec::new(),
        };
        for variable in &function.variables {
            match &variable.value {
                Shown::One { kind, text } if *kind != Kind::Text => {
                    sorted.short.push((&variable.name, text));
                }
                Shown::Unsupported => sorted.unsupported.push(&variable.name),
                _ => sorted.rows.push(variable),
            }
        }
        sorted
    }
}

#[cfg(test)]
#[path = "page_tests.rs"]
mod tests;
