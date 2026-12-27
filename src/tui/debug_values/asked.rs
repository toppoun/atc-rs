//! What GDB is asked for: the arrays on the screen with what is near it, and when that is not enough
//! any more.
//!
//! **Not every move asks.** More rows are read than are visible, and as long as half of them are left
//! on each side nothing new is asked for ([`Asked::is_enough`]). What GDB gives near the end of an
//! array is known beforehand ([`start_of`]), so an array that changes its length asks for nothing.
//!
//! What cannot be read or did not fit counts as answered. Otherwise the same would be asked for again
//! and again.

use std::ops::Range;

use super::layout::measure;
use super::page::{Block, Plan, Room, State, total_rows};
use crate::debugger::{ArrayPart, Shown, Values, ValuesView, VariableKey, ViewSize, start_of};

/// How many elements are asked for, in all arrays together. What is on the screen is always asked
/// for, also if that is more.
const MAX_ELEMENTS: u64 = 12_000;

/// What was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) view: ValuesView,
    /// How many lines above and below the screen it has.
    margin: usize,
}

/// What it is asked for.
#[derive(Clone, Copy)]
pub(super) struct Wanted<'a> {
    /// The newest ones of the source, which tell how long the arrays are. They can be old.
    pub(super) values: Option<&'a Values>,
    pub(super) state: &'a State,
    pub(super) room: Room,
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
    /// The first row that GDB is asked for. It can be behind the last one if the user wants to see
    /// a place that the array does not have at the moment.
    first: u64,
    /// The first column that the user wants, and those that are visible, of how many. `None` while
    /// it is not known how wide they are.
    column: u64,
    columns: Option<Range<u64>>,
    longest: u64,
    /// How many elements of a row come.
    most: u16,
    /// They are characters without anything between them, which do not count.
    is_board: bool,
}

impl Asked {
    /// Everything on the screen, with half a screen above and below it, or less if that is too much.
    pub(super) fn new(wanted: Wanted<'_>) -> Self {
        let Wanted {
            values,
            state,
            room,
            size,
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
            parts: Default::default(),
            size,
        };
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
        // Whoever comes back to another function finds the arrays where they were.
        for (key, array) in state.arrays().filter(|(_, array)| !array.is_folded) {
            if view.parts.contains_key(key) {
                continue;
            }
            elements += u64::from(ViewSize::ROWS) * u64::from(size.columns());
            if elements > MAX_ELEMENTS {
                break;
            }
            let part = ArrayPart {
                row: array.row,
                column: array.column,
                ..ArrayPart::default()
            };
            view.parts.insert(key.clone(), part);
        }
        (view.parts).retain(|_, part| *part != ArrayPart::default());
        Self { view, margin }
    }

    /// Whether everything that is visible now was asked for, and enough of what is next to it. What
    /// is near depends on how much of it there was room for.
    pub(super) fn is_enough(&self, wanted: Wanted<'_>) -> bool {
        let Self { view, margin } = self;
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
        near(&plan, wanted, margin / 2).iter().all(|array| {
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
            if needed.is_board {
                return 0;
            }
            let rows = needed.part().rows;
            u64::from(needed.most) * needed.total.min(rows.into()).max(1)
        })
    }
}

impl Needed {
    fn part(&self) -> ArrayPart {
        // An array that gets more rows has them at once as long as nobody made it higher.
        let rows = (self.rows.end - self.rows.start).max(ViewSize::ROWS.into());
        let rows = rows.min(ArrayPart::MAX_ROWS.into());
        ArrayPart {
            row: self.first,
            rows: rows as u16,
            column: self.column,
        }
    }

    fn is_in(&self, part: ArrayPart) -> bool {
        let start = start_of(part.row, self.total, part.rows);
        let has_rows = self.rows.is_empty()
            || start <= self.rows.start && self.rows.end <= start + u64::from(part.rows);
        let start = |column| start_of(column, self.longest, self.most);
        let read = start(part.column)..start(part.column) + u64::from(self.most);
        let has_columns = start(self.column) == read.start
            || (self.columns.as_ref())
                .is_some_and(|shown| read.start <= shown.start && shown.end <= read.end);
        has_rows && has_columns
    }
}

/// The open arrays that are on the screen or not more than `margin` lines away.
fn near<'a>(plan: &'a Plan<'_>, wanted: Wanted<'_>, margin: usize) -> Vec<Near<'a>> {
    let Wanted {
        state, room, size, ..
    } = wanted;
    let scroll = state.scroll(plan);
    let screen = scroll..scroll + room.height;
    let lines = scroll.saturating_sub(margin)..screen.end + margin;
    let needed = |block: &Block<'_>| {
        let array = block.array()?;
        let measured = measure(block, array, state, room, &screen)?;
        let is_board = matches!(array.value, Shown::Board(_));
        let near = block.rows_in(&lines);
        let deciding = &measured.deciding;
        let rows = match (near.is_empty(), deciding.is_empty()) {
            (_, true) => near,
            (true, false) => deciding.clone(),
            _ => near.start.min(deciding.start)..near.end.max(deciding.end),
        };
        let wanted = state.array(&array.key);
        Some(Needed {
            first: if rows == block.rows {
                wanted.row.max(rows.start)
            } else {
                rows.start
            },
            rows,
            total: total_rows(&array.value).unwrap_or(0),
            column: wanted.column,
            columns: measured.has_columns.then(|| measured.columns.shown.clone()),
            longest: measured.columns.total,
            most: if is_board {
                size.width()
            } else {
                size.columns()
            },
            is_board,
        })
    };
    (plan.blocks.iter())
        .filter(|block| !block.is_folded && block.is_in(&lines))
        .filter_map(|block| {
            let array = block.array()?;
            Some(Near {
                key: &array.key,
                is_visible: block.is_in(&screen),
                did_not_fit: array.value == Shown::LimitExceeded,
                needed: needed(block),
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "asked_tests.rs"]
mod tests;
