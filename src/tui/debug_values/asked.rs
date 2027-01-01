//! What GDB is asked for: the arrays on the screen with what is near it, and when that is not enough
//! any more.
//!
//! **Not every move asks.** More rows are read than are visible, and as long as half of them are left
//! on each side nothing new is asked for ([`Asked::is_enough`]). What GDB gives near the end of an
//! array is known beforehand ([`start_of`]), so an array that changes its length asks for nothing.
//!
//! What cannot be read or did not fit counts as answered. Otherwise the same would be asked for again
//! and again. Only the user can take an array that did not fit back to where it begins, which is
//! asked for once then ([`Asked::forget`]).
//!
//! **GDB goes far into a `set` only for what is on the screen** ([`ValuesView::seen`]). So it is asked
//! again when something comes there that it did not read for that reason, and when something leaves
//! that is far away: nobody has to go there at every stop any more.

use std::collections::BTreeMap;
use std::ops::Range;

use super::layout::measure;
use super::page::{Block, Content, Plan, Room, State};
use super::steady::Steady;
use crate::debugger::{
    ArrayPart, Kind, Rows, Shown, Space, Values, ValuesView, VariableKey, ViewSize, first_column,
    start_of,
};

/// How many elements are asked for, in all arrays together. What is on the screen is always asked
/// for, also if that is more.
const MAX_ELEMENTS: u64 = 12_000;

/// Whoever wants an element behind this one of a `set` has GDB go far (`SMALL` in `values_core.py`).
const FAR: u64 = 1000;

/// What was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) view: ValuesView,
    /// How many lines above and below the screen it has.
    margin: usize,
    /// These count as not asked for.
    forgotten: Vec<VariableKey>,
}

/// What it is asked for.
#[derive(Clone, Copy)]
pub(super) struct Wanted<'a> {
    /// The newest ones of the source, which tell how long the arrays are. They can be old.
    pub(super) values: Option<&'a Values>,
    pub(super) state: &'a State,
    pub(super) room: Room,
    pub(super) steady: &'a Steady,
    pub(super) size: ViewSize,
}

/// An array near the screen, and what is needed of it.
struct Near<'a> {
    key: &'a VariableKey,
    is_visible: bool,
    /// There was no room for it. It is read once it comes before the others.
    did_not_fit: bool,
    /// `None` if there is nothing to ask for.
    needed: Option<Needed>,
}

struct Needed {
    /// The rows, of how many. None for an array with one dimension.
    rows: Range<u64>,
    total: u64,
    /// The first row that GDB is asked for, and how many. It can be behind the last one if the user
    /// wants to see a place that the array does not have at the moment.
    first: u64,
    count: u64,
    /// The first column that is asked for ([`ArrayPart::column`]), and those that are visible, of how
    /// many. `None` while it is not known how wide they are.
    column: Option<u64>,
    columns: Option<Range<u64>>,
    longest: u64,
    is_bits: bool,
    /// How many elements of a row come.
    most: u16,
    /// They are characters without anything between them, which do not count.
    is_dense: bool,
}

impl Asked {
    /// Everything on the screen, with half a screen above and below it, or less if that is too much.
    /// Arrays that are not there at the moment are asked for as in `before`, so that nothing is
    /// missing when the program comes back to their function.
    pub(super) fn new(wanted: Wanted<'_>, before: Option<&Self>) -> Self {
        let Wanted {
            values,
            state,
            room,
            size,
            ..
        } = wanted;
        let plan = values.map(|values| Plan::new(values, state, room));
        let mut margin = room.height / 2;
        let (near, mut elements) = loop {
            let near = (plan.as_ref()).map_or_else(Vec::new, |plan| near(plan, wanted, margin));
            let elements = near.iter().map(Near::elements).sum::<u64>();
            if elements <= MAX_ELEMENTS || margin == 0 {
                break (near, elements);
            }
            margin /= 2;
        };
        let mut view = ValuesView {
            is_visible: true,
            order: state.selected.iter().cloned().collect(),
            folded: state.folded(),
            folded_functions: state.folded_functions().clone(),
            seen: (plan.as_ref()).map_or_else(Default::default, |plan| seen(plan, state)),
            parts: Default::default(),
            size,
        };
        view.order
            .extend(plan.iter().flat_map(|plan| pairs(plan, state)));
        for is_visible in [true, false] {
            for array in near.iter().filter(|array| array.is_visible == is_visible) {
                if state.selected.as_ref() != Some(array.key) {
                    view.order.push(array.key.clone());
                }
            }
        }
        for array in &near {
            if let Some(part) = array.needed.as_ref().map(Needed::part) {
                view.parts.insert(array.key.clone(), part);
            }
        }
        // Whoever comes back to another function finds the arrays where they were. Nobody knows what
        // is needed of one that is coming.
        let is_there = |key: &VariableKey| {
            let block = plan.as_ref().and_then(|plan| plan.find_array(key));
            let array = block.and_then(Block::array);
            array.is_some_and(|array| !matches!(array.value, Shown::Coming(_)))
        };
        let last = (before.into_iter())
            .flat_map(|before| &before.view.parts)
            .filter(|(key, _)| !is_there(key) && !view.folded.contains(key))
            .map(|(key, part)| (key, *part));
        let moved = (state.arrays()).filter(|(_, array)| !array.is_folded);
        let moved = moved.map(|(key, array)| {
            let part = ArrayPart {
                row: array.row,
                rows: array.height.most().min(room.height.max(1) as u64) as u16,
                column: array.asked_column(u64::MAX, room.width, size.columns()),
            };
            (key, part)
        });
        for (key, part) in last.chain(moved) {
            if view.parts.contains_key(key) {
                continue;
            }
            elements += u64::from(part.rows) * u64::from(size.columns());
            if elements > MAX_ELEMENTS {
                break;
            }
            view.parts.insert(key.clone(), part);
        }
        (view.parts).retain(|_, part| *part != ArrayPart::default());
        Self {
            view,
            margin,
            forgotten: Vec::new(),
        }
    }

    /// Whether an array was asked for from another place than the one where it begins.
    pub(super) fn is_moved(&self, key: &VariableKey) -> bool {
        (self.view.parts.get(key)).is_some_and(|part| part.row > 0 || part.column.is_some())
    }

    /// An array counts as not asked for, so that it is once it is visible.
    pub(super) fn forget(&mut self, key: &VariableKey) {
        self.view.order.retain(|asked| asked != key);
        self.view.parts.remove(key);
        self.forgotten.push(key.clone());
    }

    /// Whether everything that is visible now was asked for, and enough of what is next to it. What
    /// is near depends on how much of it there was room for.
    pub(super) fn is_enough(&self, wanted: Wanted<'_>) -> bool {
        let Self {
            view,
            margin,
            forgotten,
        } = self;
        let state = wanted.state;
        if view.size != wanted.size
            || view.folded != state.folded()
            || view.folded_functions != *state.folded_functions()
        {
            return false;
        }
        let Some(values) = wanted.values else {
            return true;
        };
        let plan = Plan::new(values, state, wanted.room);
        let seen = seen(&plan, state);
        let comes = |(key, rows): (&VariableKey, &(u64, u16))| {
            let variable = values.find(key);
            variable.is_some_and(|it| is_missing(&it.value, *rows, view.seen.get(key)))
        };
        let leaves = |key: &VariableKey| {
            let is_far = |part: &ArrayPart| part.row.max(part.column.unwrap_or_default()) >= FAR;
            !seen.contains_key(key)
                && view.parts.get(key).is_some_and(is_far)
                && values.find(key).is_some()
        };
        if seen.iter().any(comes) || view.seen.keys().any(leaves) {
            return false;
        }
        near(&plan, wanted, margin / 2).iter().all(|array| {
            if array.is_visible && forgotten.contains(array.key) {
                return false;
            }
            if array.did_not_fit {
                let is_selected = state.selected.as_ref() == Some(array.key);
                return !array.is_visible
                    || view.order.first() == Some(array.key)
                    || !is_selected && view.order.contains(array.key);
            }
            let part = view.parts.get(array.key).copied().unwrap_or_default();
            (array.needed.as_ref()).is_none_or(|needed| needed.is_in(part))
        })
    }
}

impl Near<'_> {
    fn elements(&self) -> u64 {
        self.needed.as_ref().map_or(0, |needed| {
            if needed.is_dense {
                return 0;
            }
            u64::from(needed.most) * needed.total.min(needed.count).max(1)
        })
    }
}

impl Needed {
    fn part(&self) -> ArrayPart {
        ArrayPart {
            row: self.first,
            rows: self.count.min(ArrayPart::MAX_ROWS.into()) as u16,
            column: self.column,
        }
    }

    fn is_in(&self, part: ArrayPart) -> bool {
        let start = start_of(part.row, self.total, part.rows);
        let has_rows = self.rows.is_empty()
            || start <= self.rows.start && self.rows.end <= start + u64::from(part.rows);
        let start = |column| start_of(first_column(column, self.is_bits), self.longest, self.most);
        let read = start(part.column)..start(part.column) + u64::from(self.most);
        let has_columns = start(self.column) == read.start
            || (self.columns.as_ref())
                .is_some_and(|shown| read.start <= shown.start && shown.end <= read.end);
        has_rows && has_columns
    }
}

/// The pairs and the tuples on the screen. One can have an array in it, and GDB reads it among the
/// arrays then.
fn pairs(plan: &Plan<'_>, state: &State) -> Vec<VariableKey> {
    let screen = plan.screen(state);
    (plan.blocks.iter())
        .filter(|block| screen.has(block))
        .filter_map(|block| match block.content {
            Content::Short(function, ..) => Some(&function.variables),
            _ => None,
        })
        .flatten()
        .filter(|variable| match variable.value {
            Shown::One { kind, .. } => kind == Kind::Pair,
            Shown::Coming(space) => matches!(space, Space::One | Space::Width(_)),
            _ => false,
        })
        .map(|variable| variable.key.clone())
        .collect()
}

/// What is on the screen and can have a `set` in it, for [`ValuesView::seen`].
fn seen(plan: &Plan<'_>, state: &State) -> BTreeMap<VariableKey, (u64, u16)> {
    let screen = plan.screen(state);
    let arrays = (plan.blocks.iter())
        .filter(|block| !block.is_folded && screen.has(block))
        .filter_map(|block| {
            let rows = screen.rows(block);
            let count = (rows.end - rows.start).clamp(1, u16::MAX.into());
            Some((block.array()?.key.clone(), (rows.start, count as u16)))
        });
    let pairs = pairs(plan, state).into_iter().map(|key| (key, (0, 1)));
    pairs.chain(arrays).collect()
}

/// Whether something of these rows is not there although it was asked for, and `asked`, the rows that
/// GDB took for those on the screen, did not have it. Then there is more of it if they do.
fn is_missing(value: &Shown, (first, count): (u64, u16), asked: Option<&(u64, u16)>) -> bool {
    let end = |(first, count): (u64, u16)| first.saturating_add(count.into());
    let rows = first..end((first, count));
    let asked_rows = asked.map_or(0..0, |asked| asked.0..end(*asked));
    let is_one = |(at, is_missing): (u64, bool)| {
        is_missing && rows.contains(&at) && !asked_rows.contains(&at)
    };
    fn of<T>(array: &Rows<T>) -> impl Iterator<Item = (u64, bool)> {
        (array.first..).zip(array.rows.iter().map(|row| row.missing.is_some()))
    }
    match value {
        Shown::Coming(_)
        | Shown::Row {
            missing: Some(_), ..
        } => asked.is_none(),
        Shown::Table { array, .. } => of(array).any(is_one),
        Shown::Board(array) => of(array).any(is_one),
        _ => false,
    }
}

/// The open arrays that are on the screen or not more than `margin` lines away.
fn near<'a>(plan: &'a Plan<'_>, wanted: Wanted<'_>, margin: usize) -> Vec<Near<'a>> {
    let Wanted {
        state,
        room,
        steady,
        size,
        ..
    } = wanted;
    let screen = plan.screen(state);
    let lines = screen.lines.start.saturating_sub(margin)..screen.lines.end + margin;
    let needed = |block: &Block<'_>| {
        let array = block.array()?;
        if matches!(array.value, Shown::Coming(_)) {
            return None;
        }
        let measured = measure(block, array, state, room, &screen, steady)?;
        let is_dense = matches!(array.value, Shown::Board(_) | Shown::Line { .. });
        let near = block.rows_in(&lines);
        let deciding = &measured.deciding;
        let mut rows = match (near.is_empty(), deciding.is_empty()) {
            (_, true) => near,
            (true, false) => deciding.clone(),
            _ => near.start.min(deciding.start)..near.end.max(deciding.end),
        };
        if steady.held.as_ref() == Some(&array.key) && !rows.is_empty() {
            // The lower edge can go to the end of the screen at any moment, and move the page then.
            let end = measured.seen.start + (room.height + margin) as u64;
            rows.end = rows.end.max(end.min(block.total));
        }
        let wanted = state.array(&array.key);
        // Rows that come to its end are there at once, as far as they would be near the screen.
        let below = (lines.end.saturating_sub(block.start + 1) as u64).max(ViewSize::ROWS.into());
        let most = block
            .rows
            .start
            .saturating_add(wanted.height.most().min(below));
        let end = if rows.end >= block.rows.end {
            rows.end.max(most)
        } else {
            rows.end
        };
        let longest = measured.columns.total;
        let most = if is_dense {
            size.width()
        } else {
            size.columns()
        };
        Some(Needed {
            first: if rows == block.rows {
                wanted.row.max(rows.start)
            } else {
                rows.start
            },
            count: (end - rows.start).max(1),
            rows,
            total: block.total,
            column: wanted.asked_column(longest, room.width, most),
            columns: measured.has_columns.then(|| measured.columns.shown.clone()),
            longest,
            is_bits: array.marks.is_bits,
            most,
            is_dense,
        })
    };
    (plan.blocks.iter())
        .filter(|block| !block.is_folded && block.is_in(&lines))
        .filter_map(|block| {
            let array = block.array()?;
            Some(Near {
                key: &array.key,
                is_visible: screen.has(block),
                did_not_fit: array.value == Shown::LimitExceeded,
                needed: needed(block),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "asked_tests.rs"]
mod tests;
