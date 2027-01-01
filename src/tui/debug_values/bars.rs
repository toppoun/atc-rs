//! What the mouse does with the variables: the bars of an array and of the page, the lower edge that
//! changes a height, the buttons, the names, and the wheel.
//!
//! **Everything here looks only at lengths and at what was drawn last.** No line is made, so that
//! many reports before the next drawing take no time. A drag depends only on how everything was when
//! it began and on where the mouse is now: reports in between can be missing.
//!
//! **Only what was taken hold of moves.** It is told from others by its place in the code and by the
//! run as well ([`Held`]). Once it is gone, nothing moves until the button is up ([`Drag::Gone`]),
//! whatever is below the mouse then. The wheel goes on with what it moved first for as long as it
//! turns, so that no array on the way of the page begins to move.
//!
//! **What stands out is what the wheel moves.** While it is for something else than what is at the
//! mouse, that does not stand out ([`DebugValues::lit`]).
//!
//! Terminals do not always tell that a button was released. As for the line beside the details, a
//! press is also over once the mouse moves without a button, or once another button is pressed.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::layout::{self, Entry, Part, RIGHT};
use super::page::{BlockKey, Column, Place, Plan, Start};
use super::steady::Mover;
use super::{Answer, DebugValues, ValuesDrawn};
use crate::debugger::{ExecutionGeneration, Missing, Rows, Shown, Space, Values, VariableKey};
use crate::tui::detail_scrollbar::DetailScrollbarGeometry;
use crate::tui::mouse::PointerPlace;
use crate::tui::terminal::{PointerButton, PointerKind};

/// Two clicks count as one double click if the second one ends this soon after the first.
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// The wheel goes on with the same thing if the pauses are shorter than this.
const PAUSE: Duration = Duration::from_millis(250);
/// A hand on the wheel is not quite still. A mouse that is no farther away than this, in columns and
/// lines, did not go to another place, if the wheel turns again within this time.
const SLIP: (u16, u16) = (3, 1);
const SLIP_PAUSE: Duration = Duration::from_millis(1000);
/// How many rows or elements the wheel moves.
const WHEEL: u64 = 3;
/// The lines that stay above the lower edge while it is pulled above the screen.
const ABOVE: usize = 3;
/// How fast a height grows while the mouse holds the edge at the end of the screen: rows in a second
/// at first, the time for twice as many, and the most of an array with few rows.
const GROW_FROM: f64 = 10.0;
const GROW_TWICE: f64 = 0.6;
const GROW_MOST: f64 = 60.0;
/// A longer time between two looks counts only as much.
const LOOK: Duration = Duration::from_millis(100);

const LINE: &str = "─";
const THICK_LINE: &str = "━";
const RAIL: &str = "│";
const THICK_RAIL: &str = "┃";

/// What is at a place of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Zone {
    /// The name of an array or of a function.
    Name,
    Expand,
    Reset,
    /// The values of an array with one dimension, which are its bar.
    Values,
    /// The bar beside the name of a table.
    Columns,
    /// The bar at its right.
    Rows,
    /// The empty line below its rows.
    Edge,
    /// The rest of an array.
    Body,
}

/// Tells an array that the mouse moves from every other one, also from one with the same key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    key: VariableKey,
    block: String,
    run: (u64, ExecutionGeneration),
    is_table: bool,
}

impl Held {
    fn of(key: &VariableKey, answer: &Answer) -> Option<Self> {
        let variable = answer.values.find(key)?;
        let held = Self {
            key: key.clone(),
            block: variable.block.clone(),
            run: answer.run,
            is_table: !matches!(variable.value, Shown::Row { .. } | Shown::Line { .. }),
        };
        held.is_in(answer).then_some(held)
    }

    /// Whether it is still there, with anything in it. One that could not be read for the limits is.
    fn is_in(&self, answer: &Answer) -> bool {
        self.run == answer.run
            && (answer.values.find(&self.key)).is_some_and(|variable| {
                variable.block == self.block
                    && match &variable.value {
                        Shown::Row { length, .. } | Shown::Line { length, .. } => {
                            !self.is_table && *length > 0
                        }
                        Shown::Table { array, .. } => self.is_table && array.total > 0,
                        Shown::Board(array) => self.is_table && array.total > 0,
                        Shown::LimitExceeded
                        | Shown::Folded(_)
                        | Shown::Coming(Space::Array | Space::Rows(_)) => true,
                        Shown::One { .. }
                        | Shown::Coming(Space::One | Space::Width(_))
                        | Shown::Unsupported
                        | Shown::Unreadable => false,
                    }
            })
    }
}

/// The way from where the thumb was to both ends of its bar.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Way {
    at: f32,
    before: f32,
    after: f32,
    /// The mouse was moved so far that it was no trembling hand.
    is_drag: bool,
}

impl Way {
    fn new(at: f32, before: f32, after: f32) -> Self {
        Self {
            at,
            before: before.max(0.5),
            after: after.max(0.5),
            is_drag: false,
        }
    }

    /// The part of the way before it that is left, or the part of the way behind it that is done.
    /// `None` before anything moves. Nothing jumps when it begins to.
    fn to(&mut self, at: f32, is_fine: bool) -> Option<Moved> {
        let by = at - self.at;
        if !self.is_drag {
            if by.abs() < 0.5 {
                return None;
            }
            self.is_drag = true;
            if is_fine {
                self.at += by.clamp(-0.5, 0.5);
            }
        }
        let by = at - self.at;
        Some(if by < 0.0 {
            Moved::Back((1.0 + by / self.before).max(0.0).into())
        } else {
            Moved::On((by / self.after).min(1.0).into())
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum Moved {
    Back(f64),
    On(f64),
}

impl Moved {
    /// The place between 0 and `last`, if it was `from` before.
    fn place(self, from: u64, last: u64) -> u64 {
        let from = from.min(last);
        let place = match self {
            Self::Back(part) => from as f64 * part,
            Self::On(part) => from as f64 + (last - from) as f64 * part,
        };
        (place.round() as u64).min(last)
    }

    fn is_end(self) -> bool {
        matches!(self, Self::On(part) if part >= 1.0)
    }
}

/// The edge is held at the upper or the lower end of the screen, and the height goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pull {
    is_down: bool,
    /// How long, without the time in which nothing was to see, and how many rows came of it.
    time: Duration,
    last: Instant,
    rows: u64,
}

#[derive(Debug, Clone)]
enum Drag {
    /// The first visible element was `from`, of `count` that were visible.
    Columns {
        array: Held,
        way: Way,
        from: u64,
        count: u64,
        last: Option<Column>,
    },
    Rows {
        array: Held,
        way: Way,
        from: u64,
        count: u64,
        place: Place,
        last: Option<u64>,
    },
    Edge {
        array: Held,
        at: (u16, u16),
        /// The line of the mouse when the height was changed last.
        line: u16,
        /// The first row on the page.
        row: u64,
        is_drag: bool,
        pull: Option<Pull>,
    },
    Page {
        way: Way,
        from: usize,
    },
    /// What was held is gone, and the button is still down.
    Gone,
}

impl Drag {
    fn array(&self) -> Option<&Held> {
        match self {
            Self::Columns { array, .. } | Self::Rows { array, .. } | Self::Edge { array, .. } => {
                Some(array)
            }
            Self::Page { .. } | Self::Gone => None,
        }
    }

    fn zone(&self) -> Option<Zone> {
        match self {
            Self::Columns { array, .. } if array.is_table => Some(Zone::Columns),
            Self::Columns { .. } => Some(Zone::Values),
            Self::Rows { .. } => Some(Zone::Rows),
            Self::Edge { .. } => Some(Zone::Edge),
            Self::Page { .. } | Self::Gone => None,
        }
    }
}

/// What the wheel moves.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Page,
    Rows(Held),
    Columns(Held),
    /// One that did not fit goes back to where it begins. Nothing else moves before the wheel stands
    /// still.
    Beginning(Held),
    /// Nothing that can be moved to the side.
    Nothing,
    /// It is not for the variables.
    Elsewhere,
}

impl Target {
    fn array(&self) -> Option<&Held> {
        match self {
            Self::Rows(array) | Self::Columns(array) | Self::Beginning(array) => Some(array),
            Self::Page | Self::Nothing | Self::Elsewhere => None,
        }
    }
}

#[derive(Debug)]
struct Turn {
    target: Target,
    is_sideways: bool,
    /// Where the mouse was when it began, or where it slipped to since then, and since when. The wheel
    /// is for the same for as long as it stays there.
    start: (u16, u16),
    since: Instant,
    /// What that place is once the wheel stands still.
    rest: (u16, u16),
    /// Where the mouse was at the last report, and when.
    at: (u16, u16),
    last: Instant,
    /// It was to the side, and stood still since. What stands out tells of a turn up or down again.
    is_past: bool,
}

impl Turn {
    /// Another report at `at` is for the same.
    fn goes_on(&self, is_sideways: bool, at: (u16, u16), now: Instant) -> bool {
        self.is_sideways == is_sideways && (self.is_there(at, now) || self.is_turning(now))
    }

    /// The mouse is where it was, or slipped only a little since the last report. An array that went
    /// to its beginning is there: the next turn is for something else, also at the same place.
    fn is_there(&self, at: (u16, u16), now: Instant) -> bool {
        if matches!(self.target, Target::Beginning(_)) {
            return false;
        }
        let is_near =
            self.start.0.abs_diff(at.0) <= SLIP.0 && self.start.1.abs_diff(at.1) <= SLIP.1;
        self.start == at || is_near && now.saturating_duration_since(self.last) < SLIP_PAUSE
    }

    fn is_turning(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) < PAUSE
    }
}

/// What is known of the mouse.
#[derive(Debug, Default)]
pub(super) struct Mouse {
    /// Where it was seen last without a button that is pressed somewhere else.
    at: Option<PointerPlace>,
    /// The page moved below it: nothing lights up before it moves.
    is_quiet: bool,
    drag: Option<Drag>,
    /// The last click on a lower edge, if nothing else was clicked since then.
    click: Option<(Instant, VariableKey)>,
    turn: Option<Turn>,
}

/// What the mouse did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Pointed {
    /// It was for nothing else.
    pub(in crate::tui) is_taken: bool,
    /// The screen changes.
    pub(in crate::tui) redraws: bool,
}

/// What stands out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Lit {
    pub(super) block: BlockKey,
    pub(super) zone: Zone,
    pub(super) is_held: bool,
}

impl Mouse {
    /// The lower edge of an array is held.
    fn is_at_edge(&self) -> bool {
        matches!(self.drag, Some(Drag::Edge { .. }))
    }

    /// Nothing is held any more, and nothing is known of the place of the mouse. Its button can still
    /// be down.
    pub(super) fn lose(&mut self) {
        let drag = self.drag.take().map(|_| Drag::Gone);
        *self = Self {
            drag,
            ..Self::default()
        };
    }

    /// Something else has the mouse.
    pub(super) fn release(&mut self) {
        *self = Self::default();
    }

    /// What is held or at the mouse, of what was drawn.
    fn lit(&self, drawn: &ValuesDrawn) -> Option<Lit> {
        if let Some(drag) = &self.drag {
            let (array, zone) = (drag.array()?, drag.zone()?);
            return Some(Lit {
                block: BlockKey::Variable(array.key.clone()),
                zone,
                is_held: true,
            });
        }
        let at = self.at.filter(|_| !self.is_quiet)?;
        let (entry, zone) = drawn.zone(at.cell)?;
        Some(Lit {
            block: entry.block.clone(),
            zone,
            is_held: false,
        })
    }

    /// How the bar of the page stands out if it is held or at the mouse.
    fn page_bar(&self, drawn: &ValuesDrawn) -> Option<Color> {
        match &self.drag {
            Some(Drag::Page { .. }) => Some(Color::Cyan),
            Some(_) => None,
            // It stays where it is when the page moves.
            None => (self.at)
                .filter(|at| drawn.is_on_page_bar(at.cell))
                .map(|_| Color::Gray),
        }
    }
}

/// Where the thumb of a bar with `length` places is, and how long it is, if `shown` of `total` is
/// visible. Only the ends of the array are at the ends of the bar.
fn thumb(length: usize, shown: &Range<u64>, total: u64, least: usize) -> (usize, usize) {
    let count = shown.end - shown.start;
    let last = total.saturating_sub(count);
    let size = (length as u128 * u128::from(count)).div_ceil(total.max(1).into()) as usize;
    let size = size.clamp(least.min(length), length);
    let free = length - size;
    let at = if last == 0 {
        0
    } else {
        (free as f64 * shown.start as f64 / last as f64).round() as usize
    };
    if free < 2 {
        return (at.min(free), size);
    }
    let first = usize::from(shown.start > 0);
    (
        at.clamp(first, free - usize::from(shown.start < last)),
        size,
    )
}

impl ValuesDrawn {
    /// What can be clicked at this cell.
    fn zone(&self, at: (u16, u16)) -> Option<(&Entry, Zone)> {
        if !self.lines.contains(at.into()) {
            return None;
        }
        let x = usize::from(at.0 - self.lines.x);
        let y = usize::from(at.1 - self.lines.y);
        // The name of an array is over its rows, and over the line of another one.
        let has = |entry: &&Entry| entry.lines.contains(&y) || entry.edge == Some(y);
        let entry = (self.entries.iter().find(|entry| entry.head == Some(y)))
            .or_else(|| self.entries.iter().find(has))?;
        let is_head = entry.head == Some(y);
        if is_head && x < entry.name_end {
            let can_fold = entry.is_array || matches!(entry.block, BlockKey::Title(_));
            return can_fold.then_some((entry, Zone::Name));
        }
        if !entry.is_array {
            return None;
        }
        let is_near = |at: Option<usize>| at.is_some_and(|at| (at - 1..=at + 1).contains(&x));
        let zone = if !entry.is_open() {
            Zone::Body
        } else if entry.edge == Some(y) {
            Zone::Edge
        } else if is_head && is_near(entry.expand) {
            Zone::Expand
        } else if is_head && is_near(entry.reset) {
            Zone::Reset
        } else if is_head && entry.bar.contains(&x) && !entry.columns.is_whole() {
            if entry.is_table() {
                Zone::Columns
            } else {
                Zone::Values
            }
        } else if entry.rail.contains(&y)
            && !entry.rows.is_whole()
            // Also right beside it, because it is so thin.
            && x + RIGHT + 1 >= self.lines.width.into()
        {
            Zone::Rows
        } else {
            Zone::Body
        };
        Some((entry, zone))
    }

    fn is_on_page_bar(&self, at: (u16, u16)) -> bool {
        self.max_scroll > 0
            && at.0 == self.lines.right()
            && (self.lines.top()..self.lines.bottom()).contains(&at.1)
    }

    /// The bar of the page with `scroll` lines above the screen, of `last` at most.
    pub(super) fn page_bar(&self, scroll: usize, last: usize) -> Option<DetailScrollbarGeometry> {
        let area = Rect {
            width: self.lines.width + 1,
            ..self.lines
        };
        DetailScrollbarGeometry::new(area, last, scroll, self.lines.height.into(), &[])
    }

    pub(super) fn entry_of(&self, key: &VariableKey) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.is_of(key))
    }
}

/// What the mouse does. All of it changes only what is wanted.
impl DebugValues {
    /// The mouse, after the line beside the variables. `at` is where it is, if that is known, and
    /// `is_alt` whether that key is down.
    pub(in crate::tui) fn pointer(
        &mut self,
        kind: PointerKind,
        is_alt: bool,
        at: Option<PointerPlace>,
        now: Instant,
    ) -> Pointed {
        let look = |it: &Self| {
            // The bar of the rows is as long as the area while it is held, with the mouse on it.
            let is_on_rail = matches!(it.mouse.drag, Some(Drag::Rows { .. }));
            (
                it.wanted.number,
                it.stands_out(),
                it.mouse.at.filter(|_| is_on_rail).map(|at| at.cell.1),
            )
        };
        let before = look(self);
        let is_taken = self.take(kind, is_alt, at, now);
        Pointed {
            is_taken,
            redraws: look(self) != before,
        }
    }

    fn take(
        &mut self,
        kind: PointerKind,
        is_alt: bool,
        at: Option<PointerPlace>,
        now: Instant,
    ) -> bool {
        let is_held = self.mouse.drag.is_some();
        let is_inside = |it: &Self| {
            let drawn = it.drawn.as_ref();
            at.zip(drawn)
                .is_some_and(|(at, drawn)| drawn.area.contains(at.cell.into()))
        };
        match kind {
            PointerKind::Down(button) => {
                self.let_go();
                let is_inside = is_inside(self);
                self.mouse.at = at;
                (self.mouse.is_quiet, self.mouse.turn) = (false, None);
                let click = self.mouse.click.take();
                if let Some(at) = at.filter(|_| is_inside && button == PointerButton::Left) {
                    self.press(at);
                    if self.mouse.is_at_edge() {
                        self.mouse.click = click;
                    }
                }
                is_inside
            }
            PointerKind::Drag(PointerButton::Left) if is_held => {
                if at.is_some() {
                    self.mouse.at = at;
                }
                self.follow(now);
                true
            }
            PointerKind::Up(_) if is_held => {
                if at.is_some() {
                    self.mouse.at = at;
                }
                self.follow(now);
                self.end_press(now);
                self.let_go();
                true
            }
            PointerKind::Move => {
                self.let_go();
                if self.mouse.at.map(|at| at.cell) != at.map(|at| at.cell) {
                    self.mouse.is_quiet = false;
                }
                self.mouse.at = at;
                self.end_turn(now);
                false
            }
            PointerKind::Up(_) => {
                self.mouse.at = at;
                false
            }
            // Something else is dragged across the variables.
            PointerKind::Drag(_) => {
                if !is_held {
                    self.mouse.at = None;
                }
                is_held
            }
            PointerKind::ScrollUp
            | PointerKind::ScrollDown
            | PointerKind::ScrollLeft
            | PointerKind::ScrollRight => {
                if is_held {
                    return true;
                }
                let Some(at) = at else {
                    return false;
                };
                let is_forward = matches!(kind, PointerKind::ScrollDown | PointerKind::ScrollRight);
                self.turn(is_forward, is_sideways(kind, is_alt), at, now)
            }
        }
    }

    /// The button is up, or nobody knows of it.
    fn let_go(&mut self) {
        if self.mouse.drag.take().is_some() {
            self.steady.release();
        }
    }

    /// What was held is not there any more, or a window is over it. Nothing else is taken before the
    /// button is up.
    pub(super) fn lose(&mut self) {
        if matches!(&self.mouse.drag, Some(drag) if !matches!(drag, Drag::Gone)) {
            self.steady.release();
            self.mouse.drag = Some(Drag::Gone);
        }
    }

    /// Ends a drag whose array is not in `answer`, which came now or is on the screen from now on.
    /// `None`: there are no variables.
    pub(super) fn check_held(&mut self, answer: Option<&Answer>) {
        let drag = self.mouse.drag.as_ref();
        if let Some(array) = drag.and_then(Drag::array)
            && !answer.is_some_and(|answer| array.is_in(answer))
        {
            self.lose();
        }
    }

    /// Whether this turn of the wheel is for the same as the one before it, whatever is below the
    /// mouse now. So it does not have to wait for a drawing.
    pub(in crate::tui) fn goes_on_turning(
        &self,
        kind: PointerKind,
        is_alt: bool,
        at: Option<(u16, u16)>,
        now: Instant,
    ) -> bool {
        let turn = self.mouse.turn.as_ref().zip(at);
        turn.is_some_and(|(turn, at)| {
            turn.target != Target::Elsewhere
                && (turn.is_turning(now) || turn.goes_on(is_sideways(kind, is_alt), at, now))
        })
    }

    // -----------------------------------------------------------------------------------------
    // Where the user wants everything to be, which can be ahead of what is drawn.

    /// The values on the screen.
    pub(super) fn shown_values(&self) -> Option<Arc<Values>> {
        (self.picture.as_ref()).map(|picture| Arc::clone(&picture.answer.values))
    }

    /// The columns of an array that are visible at the place that the user wants, and whether that is
    /// known for sure. Otherwise they are as many as now.
    pub(super) fn wanted_columns(&self, key: &VariableKey) -> Option<(Part, bool)> {
        let values = self.shown_values()?;
        let (state, room) = (&self.wanted.state, self.room);
        let plan = Plan::new(&values, state, room);
        let block = plan.find_array(key).filter(|block| !block.is_folded)?;
        let screen = plan.screen(state);
        let array = block.array()?;
        let measured = layout::measure(block, array, state, room, &screen, &self.steady)?;
        let columns = measured.columns;
        if measured.has_columns && !columns.shown.is_empty() {
            return Some((columns, true));
        }
        let total = columns.total;
        let drawn = self.drawn.as_ref().and_then(|drawn| drawn.entry_of(key));
        let count = drawn.map_or(1, |entry| entry.columns.count()).max(1);
        let count = count.min(total);
        let start = (state.array(key)).start(total, room.width, array.marks.is_bits);
        let first = match start {
            Start::Kept(first) | Start::From(first) => first,
            Start::Until(end) => end.min(total).saturating_sub(count),
        };
        let first = first.min(total - count);
        let shown = first..first + count;
        Some((Part { shown, total }, false))
    }

    /// The rows of an array that are visible then, and where it is.
    pub(super) fn wanted_rows(&self, key: &VariableKey) -> Option<(Part, Place)> {
        let values = self.shown_values()?;
        let plan = Plan::new(&values, &self.wanted.state, self.room);
        let block = plan.find_array(key).filter(|it| !it.rows.is_empty())?;
        let screen = plan.screen(&self.wanted.state);
        let seen = screen.rows(block);
        let part = Part {
            // One that is not on the screen moves as if all of it was.
            shown: if seen.is_empty() {
                block.rows.clone()
            } else {
                seen
            },
            total: block.total,
        };
        Some((part, screen.place(block)))
    }

    /// The first line of the page on the screen, and the last one that can be.
    pub(super) fn wanted_scroll(&self) -> Option<(usize, usize)> {
        let values = self.shown_values()?;
        let plan = Plan::new(&values, &self.wanted.state, self.room);
        let line = self.wanted.state.scroll(&plan);
        Some((line, plan.max_scroll().max(line)))
    }

    /// Whether nothing on the screen of an open array was read because of the limits, at another place
    /// than the one where it begins. That place can be the reason, and without rows nothing leads away
    /// from there. As long as one row is there, the array moves as any other.
    fn is_lost(&self, key: &VariableKey) -> bool {
        fn are_lost<T>(array: &Rows<T>, seen: Range<u64>) -> bool {
            let mut seen = (array.first..)
                .zip(&array.rows)
                .filter(|(at, _)| seen.contains(at))
                .peekable();
            seen.peek().is_some()
                && seen.all(|(_, row)| row.missing == Some(Missing::LimitExceeded))
        }
        let seen = || (self.wanted_rows(key)).map_or(0..0, |(rows, _)| rows.shown);
        let is_late = |values: Arc<Values>| {
            (values.find(key)).is_some_and(|variable| match &variable.value {
                Shown::LimitExceeded => true,
                Shown::Row { missing, .. } => *missing == Some(Missing::LimitExceeded),
                Shown::Table { array, .. } => are_lost(array, seen()),
                Shown::Board(array) => are_lost(array, seen()),
                _ => false,
            })
        };
        let state = &self.wanted.state;
        self.shown_values().is_some_and(is_late)
            && !state.array(key).is_folded
            && (state.is_moved(key) || self.asked.as_ref().is_some_and(|it| it.is_moved(key)))
    }

    // -----------------------------------------------------------------------------------------
    // How it gets there.

    /// Takes an array that is lost back to where it begins, and asks for it there. Returns whether it
    /// was lost: one that does not fit at its beginning either is not asked for again.
    pub(super) fn begin_anew(&mut self, key: &VariableKey) -> bool {
        let Some(values) = self.shown_values().filter(|_| self.is_lost(key)) else {
            return false;
        };
        self.wanted.state.begin_anew(&values, self.room, key);
        for asked in [&mut self.asked, &mut self.asked_before]
            .into_iter()
            .flatten()
        {
            asked.forget(key);
        }
        self.steady.forget(key);
        self.moving.retain(|moving| moving != key);
        self.changed()
    }

    /// `column` is where the user wants an array to be.
    pub(super) fn move_columns(&mut self, key: &VariableKey, column: Column) {
        let values = self.shown_values();
        let is_bits = values.is_some_and(|it| it.find(key).is_some_and(|it| it.marks.is_bits));
        let before = self.wanted.state.array(key);
        let mut array = before;
        array.set_column(column, is_bits);
        if (array.column, array.kept) == (before.column, before.kept) {
            return;
        }
        self.wanted.state.set_array(key, array);
        if !self.moving.contains(key) {
            self.moving.push(key.clone());
        }
        self.changed();
    }

    /// `row` comes to where the first visible one was at `place`.
    pub(super) fn move_rows(&mut self, key: &VariableKey, row: u64, place: Place, mover: Mover) {
        let Some(values) = self.shown_values() else {
            return;
        };
        let line = |it: &Self| {
            it.wanted
                .state
                .scroll(&Plan::new(&values, &it.wanted.state, it.room))
        };
        let (before, state) = (line(self), self.wanted.state.clone());
        self.wanted
            .state
            .show_row(&values, self.room, key, row, place);
        if self.wanted.state == state {
            return;
        }
        self.rows_move(Some(key), line(self) != before, mover);
        self.changed();
    }

    pub(super) fn move_page(&mut self, line: usize, mover: Mover) {
        let Some(values) = self.shown_values() else {
            return;
        };
        let state = &mut self.wanted.state;
        let plan = Plan::new(&values, state, self.room);
        if state.scroll(&plan) == line {
            return;
        }
        state.scroll_to(&plan, line);
        self.is_scrolled = true;
        self.rows_move(None, true, mover);
        self.changed();
    }

    fn move_edge(&mut self, key: &VariableKey, rows: (u64, u64), line: usize) {
        let Some(values) = self.shown_values() else {
            return;
        };
        let state = self.wanted.state.clone();
        (self.wanted.state).set_height(&values, self.room, key, rows, line);
        if self.wanted.state != state {
            // Everything below it moves as well.
            self.rows_move(Some(key), true, Mover::Button);
            self.changed();
        }
    }

    // -----------------------------------------------------------------------------------------
    // The buttons of the mouse.

    fn press(&mut self, at: PointerPlace) {
        let Some(drawn) = &self.drawn else {
            return;
        };
        if drawn.is_on_page_bar(at.cell) {
            self.press_page_bar(at);
            return;
        }
        let Some((entry, zone)) = drawn.zone(at.cell) else {
            return;
        };
        let (entry, x) = (entry.clone(), usize::from(at.cell.0 - drawn.lines.x));
        let y = usize::from(at.cell.1 - drawn.lines.y);
        if zone == Zone::Edge && !self.is_in_place(&entry) {
            return;
        }
        let BlockKey::Variable(key) = &entry.block else {
            self.fold(&entry.block);
            return;
        };
        if self.wanted.state.selected.as_ref() != Some(key) {
            self.wanted.state.selected = Some(key.clone());
            self.changed();
        }
        match zone {
            Zone::Name => self.fold(&entry.block),
            Zone::Expand | Zone::Reset => self.push(key, zone == Zone::Expand),
            Zone::Values => self.hold_columns(key, &entry, at.x),
            Zone::Columns => self.press_columns(key, &entry, x, at.x),
            Zone::Rows => self.press_rows(key, &entry, y, at.y),
            Zone::Edge => self.hold_edge(key, at.cell),
            Zone::Body => {}
        }
    }

    fn held(&self, key: &VariableKey) -> Option<Held> {
        Held::of(key, &self.picture.as_ref()?.answer)
    }

    fn fold(&mut self, block: &BlockKey) {
        let Some(values) = self.shown_values() else {
            return;
        };
        if let BlockKey::Variable(key) = block {
            // One that did not fit is at its beginning when it is opened again.
            self.begin_anew(key);
            self.steady.forget(key);
        }
        self.wanted.state.toggle(&values, self.room, block);
        self.changed();
    }

    /// One of the two buttons beside a name.
    fn push(&mut self, key: &VariableKey, is_expand: bool) {
        let Some(values) = self.shown_values() else {
            return;
        };
        self.keep_columns(None);
        self.steady.forget(key);
        let state = &mut self.wanted.state;
        if is_expand {
            state.expand(&values, self.room, key);
        } else {
            state.reset_height(&values, self.room, key);
        }
        self.changed();
    }

    fn hold_columns(&mut self, key: &VariableKey, entry: &Entry, x: f32) {
        let (Some(array), Some((columns, _))) = (self.held(key), self.wanted_columns(key)) else {
            return;
        };
        let (at, size) = thumb(entry.bar.len(), &columns.shown, columns.total, 3);
        let after = entry.bar.len() - size - at;
        self.mouse.drag = Some(Drag::Columns {
            array,
            way: Way::new(x, at as f32, after as f32),
            from: columns.shown.start,
            count: columns.count(),
            last: None,
        });
    }

    /// The thumb is taken hold of, and beside it the array moves by what is visible.
    fn press_columns(&mut self, key: &VariableKey, entry: &Entry, column: usize, x: f32) {
        let Some((columns, is_known)) = self.wanted_columns(key) else {
            return;
        };
        let (at, size) = thumb(entry.bar.len(), &columns.shown, columns.total, 3);
        let column = column - entry.bar.start;
        if (at..at + size).contains(&column) {
            self.hold_columns(key, entry, x);
        } else if !is_known {
            // Whoever clicks faster than the elements come would miss some of them.
        } else if column < at {
            self.move_columns(key, Column::Until(columns.shown.start));
        } else if columns.shown.end < columns.total {
            self.move_columns(key, Column::From(columns.shown.end));
        }
    }

    fn press_rows(&mut self, key: &VariableKey, entry: &Entry, line: usize, y: f32) {
        let (Some(array), Some((rows, place))) = (self.held(key), self.wanted_rows(key)) else {
            return;
        };
        if rows.shown.is_empty() {
            return;
        }
        let (at, size) = thumb(entry.rail.len(), &rows.shown, rows.total, 1);
        let (first, count) = (rows.shown.start, rows.count());
        let line = line - entry.rail.start;
        if (at..at + size).contains(&line) {
            // The way is as long as the area is high, so that both ends can be reached.
            let (top, bottom) = self.drawn.as_ref().map_or((0, 0), |drawn| {
                (drawn.lines.top(), drawn.lines.bottom().saturating_sub(1))
            });
            self.mouse.drag = Some(Drag::Rows {
                array,
                way: Way::new(y, y - f32::from(top), f32::from(bottom) - y),
                from: first,
                count,
                place,
                last: None,
            });
        } else if line < at {
            self.move_rows(key, first.saturating_sub(count), place, Mover::Button);
            self.steady.release();
        } else {
            let last = rows.total - count;
            self.move_rows(key, (first + count).min(last), place, Mover::Button);
            self.steady.release();
        }
    }

    /// Whether the rows of an array are on the screen where the user wants them. Otherwise that is
    /// on its way, and its lower edge will be in another line than it seems: whoever took it there
    /// would change the height by more than the mouse moves.
    fn is_in_place(&self, entry: &Entry) -> bool {
        let (BlockKey::Variable(key), Some(drawn), Some(values)) =
            (&entry.block, &self.drawn, self.shown_values())
        else {
            return false;
        };
        let state = &self.wanted.state;
        let plan = Plan::new(&values, state, self.room);
        plan.find_array(key).is_some_and(|block| {
            let screen = plan.screen(state);
            let edge = (block.end() - 1).checked_sub(screen.lines.start);
            drawn.scroll == screen.lines.start
                && entry.edge == edge
                && entry.height == block.rows.end - block.rows.start
                && entry.rows.shown == screen.rows(block)
        })
    }

    fn hold_edge(&mut self, key: &VariableKey, at: (u16, u16)) {
        let (Some(array), Some(values)) = (self.held(key), self.shown_values()) else {
            return;
        };
        let plan = Plan::new(&values, &self.wanted.state, self.room);
        let Some(row) = plan.find_array(key).map(|block| block.rows.start) else {
            return;
        };
        self.steady.held = Some(key.clone());
        self.mouse.drag = Some(Drag::Edge {
            array,
            at,
            line: at.1,
            row,
            is_drag: false,
            pull: None,
        });
    }

    fn press_page_bar(&mut self, at: PointerPlace) {
        let Some((from, last)) = self.wanted_scroll() else {
            return;
        };
        let drawn = self.drawn.as_ref();
        let Some(bar) = drawn.and_then(|drawn| drawn.page_bar(from, last)) else {
            return;
        };
        let row = at.cell.1;
        let by = usize::from(bar.track_len).max(1);
        if (bar.thumb_start_row..bar.thumb_end_row()).contains(&row) {
            let before = f32::from(bar.thumb_start_row - bar.track_start_row);
            let after = f32::from(bar.track_end_row() - bar.thumb_end_row());
            self.mouse.drag = Some(Drag::Page {
                way: Way::new(at.y, before, after),
                from,
            });
        } else {
            let to = if row < bar.thumb_start_row {
                from.saturating_sub(by)
            } else {
                (from + by).min(last)
            };
            self.move_page(to, Mover::Button);
            self.steady.release();
        }
    }

    /// The button is down, and the mouse is somewhere.
    pub(super) fn follow(&mut self, now: Instant) {
        let Some(at) = self.mouse.at else {
            return;
        };
        let Some(mut drag) = self.mouse.drag.take() else {
            return;
        };
        match &mut drag {
            Drag::Columns {
                array,
                way,
                from,
                count,
                last,
            } => {
                if let Some(moved) = way.to(at.x, at.is_fine)
                    && let Some((columns, _)) = self.wanted_columns(&array.key)
                {
                    let to = moved.place(*from, columns.total.saturating_sub(*count));
                    // Where the last ones begin is known once they are there.
                    let to = if moved.is_end() {
                        Column::LAST
                    } else {
                        Column::From(to)
                    };
                    if last.replace(to) != Some(to) {
                        self.move_columns(&array.key, to);
                    }
                }
            }
            Drag::Rows {
                array,
                way,
                from,
                count,
                place,
                last,
            } => {
                if let Some(moved) = way.to(at.y, at.is_fine)
                    && let Some((rows, _)) = self.wanted_rows(&array.key)
                {
                    let to = moved.place(*from, rows.total.saturating_sub(*count));
                    if last.replace(to) != Some(to) {
                        self.move_rows(&array.key, to, *place, Mover::Button);
                    }
                }
            }
            Drag::Edge {
                array,
                at: from,
                line,
                row,
                is_drag,
                pull,
            } => {
                *is_drag |= at.cell.1 != from.1;
                if *is_drag {
                    let is_moved = std::mem::replace(line, at.cell.1) != at.cell.1;
                    self.follow_edge(&array.key, *row, pull, (at.cell.1, is_moved), now);
                }
            }
            Drag::Page { way, from } => {
                if let Some(moved) = way.to(at.y, at.is_fine)
                    && let Some((_, last)) = self.wanted_scroll()
                {
                    let to = moved.place(*from as u64, last as u64);
                    self.move_page(to as usize, Mover::Button);
                }
            }
            Drag::Gone => {}
        }
        self.mouse.drag = Some(drag);
    }

    /// The lower edge comes to the line of the mouse. At both ends of the screen it goes on by itself.
    /// If the mouse was not moved to that line now, an array that is too short for it keeps the height
    /// that it has once it is long again.
    fn follow_edge(
        &mut self,
        key: &VariableKey,
        row: u64,
        pull: &mut Option<Pull>,
        (y, is_moved): (u16, bool),
        now: Instant,
    ) {
        let (Some(values), Some(drawn)) = (self.shown_values(), &self.drawn) else {
            return;
        };
        let y = usize::from(y.saturating_sub(drawn.lines.y));
        let plan = Plan::new(&values, &self.wanted.state, self.room);
        let Some(block) = plan.find_array(key).filter(|it| !it.rows.is_empty()) else {
            return;
        };
        let height = self.room.height;
        let line = self.wanted.state.scroll(&plan);
        let (start, count) = (block.start, block.rows.end - block.rows.start);
        let is_above = line > 0 && y < ABOVE && start + 1 < line + ABOVE;
        let is_below = y + 1 >= height && count < block.total;
        let end = (is_below || is_above).then_some(is_below);
        if end.is_some() && pull.map(|pull| pull.is_down) == end {
            return;
        }
        let y = if is_above {
            ABOVE
        } else {
            y.min(height.saturating_sub(1))
        };
        let rows = (line + y).saturating_sub(start + 1) as u64;
        let most = self.wanted.state.array(key).height.most();
        if !is_moved && rows.min(most) >= block.total {
            return;
        }
        self.move_edge(key, (row, rows), line);
        *pull = end.map(|is_down| Pull {
            is_down,
            time: Duration::ZERO,
            last: now,
            rows: 0,
        });
    }

    /// New values came. The lower edge stays below the mouse, also if the lines above it are others.
    pub(super) fn follow_values(&mut self, now: Instant) -> bool {
        let number = self.wanted.number;
        if self.mouse.is_at_edge() {
            self.follow(now);
        }
        self.wanted.number != number
    }

    /// The height goes on while the edge is held at an end of the screen, faster and faster. It
    /// stands still while there are no values to see, and while the array is shorter than that.
    pub(super) fn pull(&mut self, now: Instant) -> bool {
        let values = self.shown_values();
        let Some(Drag::Edge {
            array,
            row,
            pull: Some(pull),
            ..
        }) = &mut self.mouse.drag
        else {
            return false;
        };
        let time = now.saturating_duration_since(pull.last).min(LOOK);
        pull.last = now;
        let Some(values) = values else {
            return false;
        };
        let (key, row) = (array.key.clone(), *row);
        let plan = Plan::new(&values, &self.wanted.state, self.room);
        let Some(block) = plan.find_array(&key).filter(|it| !it.rows.is_empty()) else {
            return false;
        };
        if self.wanted.state.array(&key).height.most() > block.total {
            return false;
        }
        pull.time += time;
        let rows = pulled(pull.time, block.total);
        let more = rows - pull.rows;
        pull.rows = rows;

        let is_down = pull.is_down;
        let (height, line) = (self.room.height, self.wanted.state.scroll(&plan));
        let (start, count) = (block.start, block.rows.end - block.rows.start);
        // The edge is at that end each time, also if the lines above it are others now.
        let end = line
            + if is_down {
                height.saturating_sub(1)
            } else {
                ABOVE
            };
        let at_end = end.saturating_sub(start + 1) as u64;
        let (rows, to) = if is_down {
            let rows = (count + more).max(at_end).min(block.total);
            let bottom = start + rows as usize + 2;
            (rows, bottom.saturating_sub(height).max(line))
        } else {
            let rows = count.saturating_sub(more).min(at_end).max(1);
            let bottom = start + 1 + rows as usize;
            (rows, bottom.saturating_sub(ABOVE).min(line))
        };
        if rows == count && to == line {
            return false;
        }
        self.move_edge(&key, (row, rows), to);
        true
    }

    /// A click on the lower edge, or the second one.
    fn end_press(&mut self, now: Instant) {
        let last = self.mouse.click.take();
        let Some(Drag::Edge {
            array,
            is_drag: false,
            ..
        }) = &self.mouse.drag
        else {
            return;
        };
        let key = array.key.clone();
        let is_second = last.is_some_and(|(then, other)| {
            other == key && now.saturating_duration_since(then) <= DOUBLE_CLICK
        });
        if is_second {
            self.push(&key, false);
        } else {
            self.mouse.click = Some((now, key));
        }
    }

    // -----------------------------------------------------------------------------------------
    // The wheel.

    /// Returns whether it was for the variables.
    fn turn(
        &mut self,
        is_forward: bool,
        is_sideways: bool,
        at: PointerPlace,
        now: Instant,
    ) -> bool {
        if self.mouse.at.map(|at| at.cell) != Some(at.cell) {
            (self.mouse.at, self.mouse.is_quiet) = (Some(at), false);
        }
        self.end_turn(now);
        let last = self.mouse.turn.take();
        if let Some(turn) = &last
            && turn.is_sideways != is_sideways
            && turn.is_turning(now)
        {
            // A finger that does not go quite straight.
            let is_ours = turn.target != Target::Elsewhere;
            self.mouse.turn = last;
            return is_ours;
        }
        let same = last.filter(|it| it.goes_on(is_sideways, at.cell, now));
        let (start, since, rest) = match &same {
            None => (at.cell, now, at.cell),
            Some(turn) if !turn.is_there(at.cell, now) || self.is_beside(turn, at.cell) => {
                (turn.start, turn.since, turn.start)
            }
            // A slip counts from the new place, so that many small ones are none of them another place.
            // But a mouse that goes away while the wheel sends many reports is only a little farther
            // with each of them, so meanwhile the place does not follow it more often than this.
            Some(turn) if now.saturating_duration_since(turn.since) < PAUSE => {
                (turn.start, turn.since, at.cell)
            }
            Some(_) => (at.cell, now, at.cell),
        };
        let target = match same.map(|turn| turn.target) {
            // It is gone. What is in its place now does not begin to move instead.
            Some(Target::Rows(array)) if !self.is_open_now(&array) => Target::Page,
            Some(Target::Columns(array)) if !self.is_open_now(&array) => {
                if is_sideways {
                    Target::Nothing
                } else {
                    Target::Page
                }
            }
            Some(target) => target,
            None => {
                self.mouse.is_quiet = false;
                let lost = self
                    .lost_at(at.cell)
                    .filter(|_| !is_forward && !is_sideways);
                lost.map(Target::Beginning)
                    .unwrap_or_else(|| self.target(is_sideways, at.cell, self.drawn.as_ref()))
            }
        };
        let is_ours = target != Target::Elsewhere;
        let mover = Mover::Step(now);
        let step = |from: u64, by: u64, last: u64| {
            if is_forward {
                from.saturating_add(by).min(last.max(from))
            } else {
                from.saturating_sub(by)
            }
        };
        match &target {
            Target::Page => {
                // The page moved through the rows of an array until they were too far away.
                let top = self.wanted.state.top_array().filter(|_| !is_forward);
                if let Some(key) = top.cloned()
                    && self.begin_anew(&key)
                {
                    self.mouse.is_quiet = true;
                } else if let Some((line, last)) = self.wanted_scroll() {
                    let to = step(line as u64, WHEEL, last as u64) as usize;
                    self.move_page(to, mover);
                    self.mouse.is_quiet = true;
                }
            }
            Target::Rows(array) => {
                if let Some((rows, place)) = self.wanted_rows(&array.key)
                    && !rows.shown.is_empty()
                {
                    let by = WHEEL.min(rows.count());
                    let to = step(rows.shown.start, by, rows.total - rows.count());
                    self.move_rows(&array.key, to, place, mover);
                } else if !is_forward {
                    self.begin_anew(&array.key);
                }
            }
            Target::Beginning(array) => {
                if !is_forward {
                    self.begin_anew(&array.key);
                }
            }
            Target::Columns(array) => self.step_columns(&array.key, is_forward, WHEEL),
            Target::Nothing | Target::Elsewhere => {}
        }
        self.mouse.turn = Some(Turn {
            target,
            is_sideways,
            start,
            since,
            rest,
            at: at.cell,
            last: now,
            is_past: false,
        });
        is_ours
    }

    /// Something else than what the wheel moves is at the mouse: it slipped there for a moment, or the
    /// user went away. The bar of an array does not count while the page moves, as it comes to the mouse
    /// by itself then. Nothing else does that.
    fn is_beside(&self, turn: &Turn, at: (u16, u16)) -> bool {
        let there = self.target(turn.is_sideways, at, self.drawn.as_ref());
        there != turn.target && (turn.target != Target::Page || there == Target::Elsewhere)
    }

    /// The wheel stood still for so long that it is for what is at the mouse now, if that is not
    /// where it was. Returns whether something else stands out for that.
    pub(super) fn end_turn(&mut self, now: Instant) -> bool {
        let Some(turn) = self.mouse.turn.as_mut().filter(|it| !it.is_turning(now)) else {
            return false;
        };
        turn.start = turn.rest;
        let is_elsewhere = !(self.mouse.at).is_some_and(|at| turn.is_there(at.cell, now));
        if !is_elsewhere && (!turn.is_sideways || turn.is_past) {
            return false;
        }
        let before = self.stands_out();
        if is_elsewhere {
            (self.mouse.turn, self.mouse.is_quiet) = (None, false);
        } else if let Some(turn) = &mut self.mouse.turn {
            turn.is_past = true;
        }
        self.stands_out() != before
    }

    /// It is there and open, so the wheel goes on with it. While the program runs nobody knows.
    fn is_open_now(&self, array: &Held) -> bool {
        (self.picture.as_ref()).is_none_or(|picture| array.is_in(&picture.answer))
            && !self.wanted.state.array(&array.key).is_folded
    }

    /// The array at `at` that did not fit where it is, for a wheel that turns up.
    fn lost_at(&self, at: (u16, u16)) -> Option<Held> {
        let (entry, _) = self.drawn.as_ref()?.zone(at)?;
        match &entry.block {
            BlockKey::Variable(key) if self.is_lost(key) => self.held(key),
            _ => None,
        }
    }

    /// What a wheel that begins to turn at `at` is for.
    fn target(&self, is_sideways: bool, at: (u16, u16), drawn: Option<&ValuesDrawn>) -> Target {
        let Some(drawn) = drawn.filter(|drawn| drawn.area.contains(at.into())) else {
            return Target::Elsewhere;
        };
        let array = drawn.zone(at).and_then(|(entry, zone)| match &entry.block {
            BlockKey::Variable(key) if entry.is_open() => Some((self.held(key)?, zone)),
            _ => None,
        });
        match array {
            Some((array, Zone::Columns)) => Target::Columns(array),
            Some((array, _)) if is_sideways => Target::Columns(array),
            _ if is_sideways => Target::Nothing,
            Some((array, Zone::Rows)) => Target::Rows(array),
            _ => Target::Page,
        }
    }

    /// Moves an array by some elements. Near the end the last one is what the user wants to see.
    pub(super) fn step_columns(&mut self, key: &VariableKey, is_forward: bool, by: u64) {
        let Some((columns, _)) = self.wanted_columns(key) else {
            return;
        };
        let (first, last) = (columns.shown.start, columns.total - columns.count());
        if is_forward && columns.shown.end < columns.total {
            let to = first.saturating_add(by);
            let to = if to < last {
                Column::From(to)
            } else {
                Column::LAST
            };
            self.move_columns(key, to);
        } else if !is_forward && first > 0 {
            self.move_columns(key, Column::From(first.saturating_sub(by)));
        }
    }

    // -----------------------------------------------------------------------------------------
    // What stands out. Nothing here moves a value.

    /// What stands out of `drawn`: what is held, or what is at the mouse if the wheel moves that.
    ///
    /// While the wheel is for something else, an array has its bars only if it is the one that the
    /// wheel moves, or if the mouse came there since the last turn. None of them stands out then.
    pub(super) fn lit(&self, drawn: &ValuesDrawn) -> Option<Lit> {
        let lit = self.mouse.lit(drawn)?;
        let Some(turn) = self.other_turn(drawn) else {
            return Some(lit);
        };
        let is_moved = (turn.target.array())
            .filter(|array| self.is_open_now(array))
            .is_some_and(|array| lit.block == BlockKey::Variable(array.key.clone()));
        let is_new = self.mouse.at.is_some_and(|at| at.cell != turn.at);
        (is_moved || is_new).then_some(Lit {
            zone: Zone::Body,
            ..lit
        })
    }

    /// The turn of the wheel that goes on with something else than what is at the mouse.
    fn other_turn(&self, drawn: &ValuesDrawn) -> Option<&Turn> {
        let turn = self.mouse.turn.as_ref().filter(|turn| !turn.is_past)?;
        let at = self.mouse.at?;
        (self.target(false, at.cell, Some(drawn)) != turn.target).then_some(turn)
    }

    fn page_bar(&self, drawn: &ValuesDrawn) -> Option<Color> {
        let color = self.mouse.page_bar(drawn)?;
        self.other_turn(drawn).is_none().then_some(color)
    }

    fn stands_out(&self) -> (Option<Lit>, Option<Color>) {
        let drawn = self.drawn.as_ref();
        (
            drawn.and_then(|drawn| self.lit(drawn)),
            drawn.and_then(|drawn| self.page_bar(drawn)),
        )
    }

    /// The bar of the page gets the colour that tells of the mouse.
    pub(super) fn light_page_bar(&self, buffer: &mut Buffer, drawn: &ValuesDrawn) {
        if let Some(color) = self.page_bar(drawn) {
            for y in drawn.lines.top()..drawn.lines.bottom() {
                buffer[(drawn.lines.right(), y)].set_fg(color);
            }
        }
    }

    /// Draws everything that belongs to the array at which the mouse is.
    pub(super) fn draw_bars(&self, buffer: &mut Buffer, drawn: &ValuesDrawn, lit: Option<&Lit>) {
        if usize::from(drawn.lines.width) <= RIGHT {
            return;
        }
        // One that was moved with a key shows for a moment where it is.
        if let Some((key, _)) = &self.told
            && let Some(entry) = drawn.entry_of(key).filter(|entry| entry.is_open())
            && let Some((columns, _)) = self.wanted_columns(key)
        {
            self.draw_underline(buffer, drawn, entry, &columns, true);
        }
        let Some(lit) = lit else {
            return;
        };
        let BlockKey::Variable(key) = &lit.block else {
            return;
        };
        let Some(entry) = drawn.entry_of(key).filter(|entry| entry.is_open()) else {
            return;
        };
        let columns = self.wanted_columns(key).map(|(columns, _)| columns);
        let columns = columns.unwrap_or_else(|| entry.columns.clone());
        if !entry.is_table() {
            self.draw_underline(buffer, drawn, entry, &columns, lit.is_held);
            return;
        }
        let area = drawn.lines;
        let look = |mine: Zone| match (lit.zone == mine, lit.is_held) {
            (true, true) => (Color::Cyan, Color::LightCyan),
            (true, false) => (Color::Gray, Color::LightCyan),
            _ => (Color::DarkGray, Color::Cyan),
        };
        let cyan = Style::new().fg(Color::Cyan);
        if let Some(y) = entry.head.map(|y| area.y + y as u16) {
            let (rail, part) = look(Zone::Columns);
            let (at, size) = thumb(entry.bar.len(), &columns.shown, columns.total, 3);
            for (index, x) in entry.bar.clone().enumerate() {
                let is_thumb = (at..at + size).contains(&index);
                let cell = &mut buffer[(area.x + x as u16, y)];
                cell.set_symbol(if is_thumb { THICK_LINE } else { LINE });
                cell.set_fg(if is_thumb { part } else { rail });
            }
            for (x, symbol, zone) in [
                (entry.expand, "↕", Zone::Expand),
                (entry.reset, "↥", Zone::Reset),
            ] {
                if let Some(x) = x {
                    let is_lit = lit.zone == zone && !lit.is_held;
                    let style = if is_lit {
                        cyan.add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(Color::Gray)
                    };
                    buffer.set_string(area.x + x as u16, y, symbol, style);
                }
            }
            if lit.is_held && lit.zone != Zone::Edge {
                // What is drawn, and not where the mouse goes to.
                let (rows, no) = (&entry.rows, &Part::default());
                let text = if entry.has_range {
                    layout::range(rows, &entry.columns, entry.is_bits, entry.has_more)
                } else if lit.zone == Zone::Rows {
                    layout::range(rows, no, false, entry.has_more)
                } else {
                    layout::range(no, &entry.columns, entry.is_bits, false)
                };
                draw_over(buffer, area, entry, y, &text);
            }
        }
        if !entry.rows.is_whole() {
            self.draw_rail(buffer, area, entry, key, lit, look(Zone::Rows));
        }
        if let Some(y) = entry.edge.map(|y| area.y + y as u16) {
            let is_lit = lit.zone == Zone::Edge;
            let symbol = if is_lit && lit.is_held {
                THICK_LINE
            } else {
                LINE
            };
            let color = if is_lit { Color::Cyan } else { Color::DarkGray };
            for x in area.x + 2..(area.right() - RIGHT as u16).max(area.x + 2) {
                buffer[(x, y)].set_symbol(symbol).set_fg(color);
            }
            if is_lit {
                let all = if entry.height == entry.rows.total {
                    "all "
                } else {
                    ""
                };
                let text = format!(" {all}{} rows ", entry.height);
                let room = usize::from(area.width).saturating_sub(4 + RIGHT);
                buffer.set_stringn(area.x + 4, y, text, room, cyan);
            }
        }
    }

    /// The bar at the right of the rows. While it is held it is as long as the way of the mouse.
    fn draw_rail(
        &self,
        buffer: &mut Buffer,
        area: Rect,
        entry: &Entry,
        key: &VariableKey,
        lit: &Lit,
        (rail, part): (Color, Color),
    ) {
        let x = area.right() - RIGHT as u16;
        let mut draw = |y: u16, is_thumb: bool| {
            let cell = &mut buffer[(x, y)];
            cell.set_symbol(if is_thumb { THICK_RAIL } else { RAIL });
            cell.set_style(Style::reset().fg(if is_thumb { part } else { rail }));
        };
        if lit.is_held && lit.zone == Zone::Rows {
            let last = area.bottom() - 1;
            let at = self.mouse.at.map_or(area.y, |at| at.cell.1);
            for y in area.y..=last {
                draw(y, y == at.clamp(area.y, last));
            }
            return;
        }
        let rows = self.wanted_rows(key).map(|(rows, _)| rows);
        let rows = rows.unwrap_or_else(|| entry.rows.clone());
        let (at, size) = thumb(entry.rail.len(), &rows.shown, rows.total, 1);
        for (index, y) in entry.rail.clone().enumerate() {
            draw(area.y + y as u16, (at..at + size).contains(&index));
        }
    }

    /// The line below the values of an array with one dimension.
    fn draw_underline(
        &self,
        buffer: &mut Buffer,
        drawn: &ValuesDrawn,
        entry: &Entry,
        columns: &Part,
        is_held: bool,
    ) {
        let (Some(y), false) = (entry.head, columns.is_whole()) else {
            return;
        };
        let (at, size) = thumb(entry.bar.len(), &columns.shown, columns.total, 3);
        for (index, x) in entry.bar.clone().enumerate() {
            let is_thumb = (at..at + size).contains(&index);
            // Some terminals drop an underline together with its colour.
            if !is_thumb && !self.has_underline_colors {
                continue;
            }
            let cell = &mut buffer[(drawn.lines.x + x as u16, drawn.lines.y + y as u16)];
            cell.modifier.insert(Modifier::UNDERLINED);
            if self.has_underline_colors {
                cell.underline_color = match (is_thumb, is_held) {
                    (false, _) => Color::DarkGray,
                    (true, false) => Color::Cyan,
                    (true, true) => Color::LightCyan,
                };
            }
        }
    }
}

/// The keyboard makes a wheel of any mouse one that turns to the side.
fn is_sideways(kind: PointerKind, is_alt: bool) -> bool {
    is_alt || matches!(kind, PointerKind::ScrollLeft | PointerKind::ScrollRight)
}

/// Over the right end of the line with the name, where it moves nothing.
fn draw_over(buffer: &mut Buffer, area: Rect, entry: &Entry, y: u16, text: &str) {
    if text.is_empty() {
        return;
    }
    let text = format!("  {text}");
    let right = area.right() - RIGHT as u16;
    let from = area.x + (entry.name_end + 1) as u16;
    let x = right.saturating_sub(text.width() as u16).max(from);
    if x >= right {
        return;
    }
    let room = Rect {
        x,
        y,
        width: right - x,
        height: 1,
    };
    buffer.set_style(room, Style::reset());
    let cyan = Style::new().fg(Color::Cyan);
    buffer.set_stringn(x, y, text, room.width.into(), cyan);
}

/// How many rows a height grows by in this time.
fn pulled(time: Duration, total: u64) -> u64 {
    let most = (total as f64 / 4.0).max(GROW_MOST);
    let time = time.as_secs_f64();
    // The time until it is as fast as it gets.
    let whole = (most / GROW_FROM).log2() * GROW_TWICE;
    let speed = GROW_FROM * (time.min(whole) / GROW_TWICE).exp2();
    let grown = (speed - GROW_FROM) * GROW_TWICE / std::f64::consts::LN_2;
    (grown + (time - whole).max(0.0) * most) as u64
}

#[cfg(test)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
impl DebugValues {
    /// The bar that stands out, for the tests of the screen: `b rows`, `b columns`, or `the page`.
    pub(in crate::tui) fn bright_bar(&self) -> Option<String> {
        let (lit, page) = self.stands_out();
        page.map(|_| "the page".to_owned())
            .or_else(|| self.bar_of(&lit?))
    }

    /// The bar at `at`, whether it stands out or not.
    pub(in crate::tui) fn bar_at(&self, at: (u16, u16)) -> Option<String> {
        let drawn = self.drawn.as_ref()?;
        if drawn.is_on_page_bar(at) {
            return Some("the page".to_owned());
        }
        let (entry, zone) = drawn.zone(at)?;
        self.bar_of(&Lit {
            block: entry.block.clone(),
            zone,
            is_held: false,
        })
    }

    fn bar_of(&self, lit: &Lit) -> Option<String> {
        let BlockKey::Variable(key) = &lit.block else {
            return None;
        };
        let values = self.shown_values()?;
        let name = &values.find(key)?.name;
        match lit.zone {
            Zone::Rows => Some(format!("{name} rows")),
            Zone::Columns => Some(format!("{name} columns")),
            _ => None,
        }
    }

    pub(in crate::tui) fn is_mouse_at(&self, at: (u16, u16)) -> bool {
        self.mouse.at.is_some_and(|it| it.cell == at)
    }
}

#[cfg(test)]
#[path = "bars_tests.rs"]
mod tests;
