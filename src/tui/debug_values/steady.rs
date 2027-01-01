//! How the columns of an array stay where they are while its rows move up or down.
//!
//! A column is as wide as the widest of its visible values. So with every row that comes and goes the
//! numbers would jump to the side. While something moves, the columns only get wider. They get as
//! narrow as they can be once, when that is over: the button is up, or nothing came of the wheel or
//! of a key for a moment ([`PAUSE`]), because no terminal tells when the wheel stands still.
//!
//! **Every array has a clock of its own.** One that moves by itself does not keep the others wide,
//! and becomes narrow while another one still moves. All arrays on the screen move with the page.
//!
//! While something of an array is coming, its columns are not narrower than when all of it was there
//! last ([`Steady::wait`]).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::debugger::VariableKey;

/// The wheel and the keys count as still when nothing came of them for so long.
pub(super) const PAUSE: Duration = Duration::from_millis(400);

/// How wide the columns of an array are at least, and its indices.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Widths {
    pub(in crate::tui) columns: BTreeMap<u64, usize>,
    /// One for each dimension but the last one.
    pub(in crate::tui) indices: Vec<usize>,
}

impl Widths {
    fn widen(&mut self, other: &Self) {
        for (column, width) in &other.columns {
            let known = self.columns.entry(*column).or_default();
            *known = (*known).max(*width);
        }
        self.indices.resize(other.indices.len(), 0);
        for (known, width) in self.indices.iter_mut().zip(&other.indices) {
            *known = (*known).max(*width);
        }
    }
}

/// What moves something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mover {
    /// The mouse, with a button that is down.
    Button,
    /// The wheel or a key, at this moment.
    Step(Instant),
}

impl Mover {
    fn is_over(self, now: Instant) -> bool {
        match self {
            Self::Button => false,
            Self::Step(at) => now.saturating_duration_since(at) >= PAUSE,
        }
    }
}

#[derive(Debug)]
struct Moving {
    widths: Widths,
    /// What moves the rows of the array.
    mover: Option<Mover>,
    /// It moves with the page as well.
    is_on_page: bool,
}

#[derive(Debug, Default)]
pub(super) struct Steady {
    arrays: BTreeMap<VariableKey, Moving>,
    /// What moves the page.
    page: Option<Mover>,
    /// The array whose lower edge the mouse moves. All rows that can come to the screen by that
    /// decide how wide its columns are.
    pub(super) held: Option<VariableKey>,
    /// What every array looked like when nothing of it was coming.
    whole: BTreeMap<VariableKey, Widths>,
    /// Those of which something is coming now.
    coming: Vec<VariableKey>,
}

impl Steady {
    /// Nothing moves.
    #[cfg(test)]
    pub(super) const fn new() -> Self {
        Self {
            arrays: BTreeMap::new(),
            page: None,
            held: None,
            whole: BTreeMap::new(),
            coming: Vec::new(),
        }
    }

    /// The rows of an array move. It looks like `widths` until now.
    pub(super) fn array_moves(&mut self, key: &VariableKey, widths: Widths, mover: Mover) {
        self.array(key, widths).mover = Some(mover);
    }

    /// The page moves, and with it the arrays that look like this until now.
    pub(super) fn page_moves(
        &mut self,
        arrays: impl IntoIterator<Item = (VariableKey, Widths)>,
        mover: Mover,
    ) {
        self.page = Some(mover);
        for (key, widths) in arrays {
            self.array(&key, widths).is_on_page = true;
        }
    }

    fn array(&mut self, key: &VariableKey, widths: Widths) -> &mut Moving {
        self.arrays.entry(key.clone()).or_insert(Moving {
            widths,
            mover: None,
            is_on_page: false,
        })
    }

    /// The array was drawn like this. Returns whether it is one that moves.
    pub(super) fn drawn(&mut self, key: &VariableKey, widths: &Widths) -> bool {
        if !self.coming.contains(key) {
            self.whole.insert(key.clone(), widths.clone());
        }
        if self.page.is_some() {
            self.array(key, widths.clone()).is_on_page = true;
        }
        let Some(moving) = self.arrays.get_mut(key) else {
            return false;
        };
        moving.widths.widen(widths);
        true
    }

    /// Nothing is held any more.
    pub(super) fn release(&mut self) {
        self.held = None;
        self.page.take_if(|mover| *mover == Mover::Button);
        for array in self.arrays.values_mut() {
            array.mover.take_if(|mover| *mover == Mover::Button);
        }
        self.drop_still();
    }

    /// The array looks quite different from now on, so its columns are as wide as they have to be.
    pub(super) fn forget(&mut self, key: &VariableKey) {
        self.arrays.remove(key);
        self.whole.remove(key);
    }

    /// From now on something of these arrays is on the screen that is coming, and nothing of the others
    /// is.
    pub(super) fn wait(&mut self, coming: Vec<VariableKey>) {
        self.coming = coming;
    }

    /// Returns whether columns can be narrower from now on.
    pub(super) fn settle(&mut self, now: Instant) -> bool {
        self.page.take_if(|mover| mover.is_over(now));
        for array in self.arrays.values_mut() {
            array.mover.take_if(|mover| mover.is_over(now));
        }
        self.drop_still()
    }

    fn drop_still(&mut self) -> bool {
        let (before, page_moves) = (self.arrays.len(), self.page.is_some());
        (self.arrays).retain(|_, array| array.mover.is_some() || array.is_on_page && page_moves);
        self.arrays.len() != before
    }

    /// The least width of each column.
    pub(super) fn widths(&self, key: &VariableKey) -> Option<&Widths> {
        let moving = self.arrays.get(key).map(|array| &array.widths);
        moving.or_else(|| self.whole.get(key).filter(|_| self.coming.contains(key)))
    }
}

#[cfg(test)]
#[path = "steady_tests.rs"]
mod tests;
