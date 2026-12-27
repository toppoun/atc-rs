//! The variables beside the details of the sample that is debugged: which of them are shown now, and
//! what the user chose to see of them.
//!
//! `layout` makes the lines. This module decides what they are made from, and asks for what is
//! visible. Right before each drawing [`DebugValues::update`] looks at the session, and right after
//! it [`DebugValues::drawn`] learns what is on the screen now.
//!
//! **What is shown is never older than it may be.** The values of the stop before stay for a moment
//! after the program went on ([`KEPT`]), so that steps do not flicker, and then they are gone,
//! whatever happens. The session tells since when they are old, also if nothing came at several
//! stops.
//!
//! **An array moves once what was asked for is there.** Until then all of it stays: the values, the
//! indices, and the range. So there are two places of an array, the one that the user wants
//! (`wanted`) and the one that the screen shows (`shown_at`). What GDB is asked for (`asked`) can
//! begin before the wanted place, so that the end of an array is at the edge and not in the middle.
//!
//! **Moving the line beside the details asks for nothing.** While it is dragged, the widest area that
//! it can give the variables is asked for, and the drawing takes what fits. So a drag asks twice,
//! when it begins and when it ends, and never for each column. How much is asked for and from where
//! on always change together ([`DebugValues::fit`]).

mod divider;
mod layout;
#[cfg(test)]
pub(super) mod program;

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Text;
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use super::debug_hub::DebugHub;
use super::debug_view::SampleId;
use super::detail_scrollbar::{DetailScrollbarGeometry, render_detail_scrollbar};
use super::terminal::{PointerButton, PointerKind};
use crate::debugger::{
    Position, Reading, Values, ValuesSnapshot, ValuesStatus, ValuesView, VariableKey, ViewSize,
};
use divider::{Divider, Look, MIN_SIDE, Split};
use layout::{ArrayPlace, Layout, layout};

/// How long the values of the stop before stay when there are no newer ones, and how long the ones
/// of a stop may take.
const KEPT: Duration = Duration::from_millis(200);

/// How long a program can run before GDB counts as unable to tell of its variables. It is ready for
/// that before the program begins, and atc looks at it many times in a second.
const CONNECTING: Duration = Duration::from_secs(1);

/// With at least this much for both, the variables are beside the details.
const MIN_WIDTH_FOR_BOTH: u16 = 80;

/// How many lines the wheel moves, as in the details.
const SCROLL_LINES: usize = super::DETAIL_SCROLL_LINES;

const RUNNING: &str = "Running...";
const NOT_AVAILABLE: &str = "Variables are not available";

/// What `V` changed, for each of the two forms, and where the line is. It stays until atc ends.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct ValuesPane {
    /// The variables are not beside the details, though there is room.
    is_closed: bool,
    /// The variables take the place of the details where there is no room for both.
    is_in_front: bool,
    split: Split,
}

/// Where the variables are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Nowhere,
    Beside,
    /// In the place of the details.
    Instead,
}

impl ValuesPane {
    fn place(self, width: u16) -> Place {
        match (width >= MIN_WIDTH_FOR_BOTH, self) {
            (true, pane) if !pane.is_closed => Place::Beside,
            (false, pane) if pane.is_in_front => Place::Instead,
            _ => Place::Nowhere,
        }
    }

    fn toggle(&mut self, width: u16) {
        if width >= MIN_WIDTH_FOR_BOTH {
            self.is_closed = !self.is_closed;
        } else {
            self.is_in_front = !self.is_in_front;
        }
    }

    /// The width of the lines of the variables, of `width` columns for them and the details. The
    /// scrollbar has a column of its own, so that they stay where they are when it comes.
    fn line_width(self, place: Place, width: u16, is_dragged: bool) -> u16 {
        match place {
            Place::Nowhere => 0,
            Place::Instead => width.saturating_sub(1),
            Place::Beside => {
                // The most that the line can give them.
                let before = if is_dragged {
                    MIN_SIDE
                } else {
                    self.split.before(width)
                };
                width - before - 2
            }
        }
    }
}

/// The details with the rows above them, and the variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Areas {
    /// `None` while the variables are in its place.
    pub(super) detail: Option<Rect>,
    pub(super) values: Option<Rect>,
}

/// What the area has in it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum Content {
    #[default]
    Nothing,
    Values(Arc<Values>),
    Message(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn is_vertical(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }

    fn is_forward(self) -> bool {
        matches!(self, Self::Down | Self::Right)
    }
}

/// What is on the screen of the variables since the last drawing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ValuesDrawn {
    /// Where a click and the wheel are for the variables.
    area: Rect,
    /// What the line divides, if they are beside the details.
    both: Option<Rect>,
    /// Where the lines are.
    lines: Rect,
    /// The first line that is visible, and the last that can be.
    scroll: usize,
    max_scroll: usize,
    arrays: Vec<ArrayPlace>,
    /// Which of `arrays` has the mark.
    selected: Option<usize>,
}

/// An array was moved, and the answer has not been drawn yet.
#[derive(Debug, Clone)]
struct Moved {
    key: VariableKey,
    vertically: bool,
    horizontally: bool,
}

impl Moved {
    fn none(key: VariableKey) -> Self {
        Self {
            key,
            vertically: false,
            horizontally: false,
        }
    }

    fn direction_mut(&mut self, is_vertical: bool) -> &mut bool {
        if is_vertical {
            &mut self.vertically
        } else {
            &mut self.horizontally
        }
    }
}

/// An array as it was drawn last, also while it is not there or cannot be read.
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    rows: u64,
    columns: u64,
    is_board: bool,
}

impl Seen {
    fn see(&mut self, array: &ArrayPlace) {
        self.rows = array.rows.total;
        self.columns = array.columns.total;
        // One that could not be read tells nothing of its form.
        if self.columns > 0 {
            self.is_board = array.is_board;
        }
    }

    /// From where on as many elements as `size` has are asked for, so that the ones from `wanted` on
    /// are shown, or the last ones if there are not that many.
    ///
    /// An array can end before that place for a moment. What is asked for behind its end are its
    /// last elements, whatever its length is by then, and the place is right again once the array is
    /// as long as before.
    fn start(self, wanted: Position, size: ViewSize) -> Position {
        let start = |length: u64, wanted: u64, most: u16| {
            if wanted < length {
                wanted.min(length.saturating_sub(most.into()))
            } else {
                wanted
            }
        };
        let columns = columns_of(self.is_board, size);
        Position {
            row: start(self.rows, wanted.row, size.rows()),
            column: start(self.columns, wanted.column, columns),
        }
    }
}

/// What the mouse did with the line beside the details.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct DividerMoved {
    /// It was for nothing else.
    pub(super) is_taken: bool,
    /// The screen changes.
    pub(super) redraws: bool,
}

#[derive(Debug, Default)]
pub(super) struct DebugValues {
    pane: ValuesPane,
    divider: Divider,
    /// The program that everything below is about. That of the next session of the same source is
    /// the same one for this.
    program: Option<SampleId>,
    /// There is something to show variables of.
    is_open: bool,
    /// The array that the user selected, also while it is not there.
    chosen: Option<VariableKey>,
    /// See the module. Arrays that begin at their first element are in none of them.
    wanted: BTreeMap<VariableKey, Position>,
    asked: BTreeMap<VariableKey, Position>,
    shown_at: BTreeMap<VariableKey, Position>,
    /// The size that `asked` was made for.
    asked_size: ViewSize,
    seen: BTreeMap<VariableKey, Seen>,
    moved: Option<Moved>,
    /// The first visible line that the user wants. There can be fewer lines.
    scroll: usize,
    /// The selected array has to be visible in the next drawing, and until its answer is drawn.
    reveals: bool,
    content: Content,
    /// Everything that was asked for is in `content`.
    is_answered: bool,
    /// The program runs since then, and GDB has not told of itself.
    unconnected: Option<Instant>,
    /// The width of the area for the details and the variables together, once it was drawn.
    width: Option<u16>,
    drawn: Option<ValuesDrawn>,
    /// Counts what the user did here.
    changes: u64,
}

impl DebugValues {
    pub(super) fn pane(&self) -> ValuesPane {
        self.pane
    }

    pub(super) fn set_pane(&mut self, pane: ValuesPane) {
        self.pane = pane;
    }

    /// Whether `V` does something: there is something to show variables of.
    pub(super) fn is_open(&self) -> bool {
        self.is_open
    }

    /// Another number after everything that the user did here.
    pub(super) fn changes(&self) -> u64 {
        self.changes
    }

    fn place(&self, width: u16) -> Place {
        if self.is_open {
            self.pane.place(width)
        } else {
            Place::Nowhere
        }
    }

    /// Where the variables were drawn last, or will be if they were not yet.
    fn last_place(&self) -> Place {
        self.width.map_or(Place::Nowhere, |width| self.place(width))
    }

    /// Whether the variables take keys.
    pub(super) fn is_visible(&self) -> bool {
        self.last_place() != Place::Nowhere
    }

    /// `V`
    pub(super) fn toggle(&mut self) {
        self.pane.toggle(self.width.unwrap_or(MIN_WIDTH_FOR_BOTH));
        self.release_divider();
        self.changes += 1;
    }

    /// Asks for what is visible, and takes what is there. `sample` is what is debugged if its
    /// details are shown and it is not over. Returns whether the screen changes.
    pub(super) fn update(
        &mut self,
        sample: Option<&SampleId>,
        hub: &DebugHub,
        now: Instant,
    ) -> bool {
        self.is_open = sample.is_some();
        if let Some(sample) = sample
            && !(self.program.as_ref()).is_some_and(|program| program.has_source_of(sample))
        {
            self.forget();
            self.program = Some(sample.clone());
        }
        self.fit();
        hub.show_values(self.view());
        let snapshot = hub.values().filter(|_| self.is_visible());
        let was_answered = std::mem::replace(
            &mut self.is_answered,
            snapshot.as_ref().is_some_and(|it| it.is_answered),
        );
        let content = match snapshot {
            Some(snapshot) => self.content_of(snapshot, hub.program_runs(), now),
            None => {
                self.unconnected = None;
                Content::Nothing
            }
        };
        let is_new = self.content != content;
        self.content = content;
        let moves = self.is_answered && self.shown_at != self.wanted;
        if moves {
            self.shown_at.clone_from(&self.wanted);
        }
        // With an answer that changes nothing the drawing still has to look at it once.
        is_new || moves || (self.is_answered && !was_answered && self.needs_answer())
    }

    /// Something waits for the drawing of an answer.
    fn needs_answer(&self) -> bool {
        self.moved.is_some() || self.reveals
    }

    /// Forgets everything about the program before.
    fn forget(&mut self) {
        let Self {
            pane,
            is_open,
            width,
            changes,
            ..
        } = *self;
        *self = Self {
            pane,
            divider: std::mem::take(&mut self.divider),
            is_open,
            width,
            changes: changes + 1,
            ..Self::default()
        };
    }

    fn size(&self) -> ViewSize {
        let width = self.width.unwrap_or_default();
        let is_dragged = self.divider.is_dragged();
        let lines = self.pane.line_width(self.place(width), width, is_dragged);
        ViewSize::of_area(lines)
    }

    /// Another size needs other places: with more room, the end of an array begins earlier. Whatever
    /// changed the size, this comes before anything is asked for with it.
    fn fit(&mut self) {
        let size = self.size();
        if !self.is_visible() || std::mem::replace(&mut self.asked_size, size) == size {
            return;
        }
        for (key, wanted) in &self.wanted {
            if let Some(seen) = self.seen.get(key) {
                set(&mut self.asked, key, seen.start(*wanted, size));
            }
        }
    }

    /// What of the variables is visible.
    fn view(&self) -> ValuesView {
        if !self.is_visible() {
            return ValuesView::default();
        }
        ValuesView {
            is_visible: true,
            // The one with the mark if the user selected none.
            selected: (self.chosen.as_ref())
                .or_else(|| self.marked().map(|array| &array.key))
                .cloned(),
            positions: self.asked.clone(),
            size: self.size(),
        }
    }

    fn content_of(
        &mut self,
        snapshot: ValuesSnapshot,
        program_runs: bool,
        now: Instant,
    ) -> Content {
        let is_over = |since: Instant, limit| now.saturating_duration_since(since) >= limit;
        self.unconnected = (program_runs && snapshot.status == ValuesStatus::Connecting)
            .then(|| self.unconnected.unwrap_or(now));
        match (snapshot.reading, snapshot.status) {
            (Reading::Current(values), _) => Content::Values(values),
            (Reading::Failed, _) | (_, ValuesStatus::Unavailable) => {
                Content::Message(NOT_AVAILABLE)
            }
            (Reading::Nothing, _) | (_, ValuesStatus::Exited) => Content::Nothing,
            (Reading::Awaited { since, last }, _) if !is_over(since, KEPT) => {
                last.map_or(Content::Nothing, Content::Values)
            }
            (Reading::Awaited { .. }, ValuesStatus::Connecting) => {
                if (self.unconnected).is_some_and(|since| is_over(since, CONNECTING)) {
                    Content::Message(NOT_AVAILABLE)
                } else {
                    Content::Nothing
                }
            }
            (Reading::Awaited { since, .. }, ValuesStatus::Stopped(at))
                if is_over(since.max(at), KEPT) =>
            {
                Content::Message(NOT_AVAILABLE)
            }
            // Also right after a stop: the values for that are on their way.
            (Reading::Awaited { .. }, _) => Content::Message(RUNNING),
        }
    }

    // -----------------------------------------------------------------------------------------
    // The drawing.

    /// Divides `area`. The rows above the details stay also while the variables are in their place.
    pub(super) fn areas(&self, area: Rect) -> Areas {
        match self.place(area.width) {
            Place::Nowhere => Areas {
                detail: Some(area),
                values: None,
            },
            Place::Instead => Areas {
                detail: None,
                values: Some(area),
            },
            Place::Beside => {
                let detail = Rect {
                    width: self.pane.split.before(area.width),
                    ..area
                };
                Areas {
                    detail: Some(detail),
                    values: Some(Rect {
                        x: detail.right(),
                        width: area.width - detail.width,
                        ..area
                    }),
                }
            }
        }
    }

    /// Draws the variables in their part of `areas`. `whole` is what [`Self::areas`] divided. The
    /// mouse is for them, or for a dialog that is over them (`is_covered`).
    pub(super) fn draw(
        &self,
        frame: &mut Frame,
        areas: Areas,
        whole: Rect,
        is_covered: bool,
    ) -> Option<ValuesDrawn> {
        let mut area = areas.values?;
        let both = areas.detail.is_some().then_some(whole);
        let inner = if let Some(both) = both {
            // Never wider or narrower, so that nothing beside it moves.
            let (border, color) = match self.divider.look(self.pane.split.line(both)) {
                Look::Held if !is_covered => (BorderType::Thick, Color::Cyan),
                Look::Hovered if !is_covered => (BorderType::Plain, Color::Cyan),
                _ => (BorderType::Plain, Color::DarkGray),
            };
            let line = Block::default()
                .borders(Borders::LEFT)
                .border_type(border)
                .border_style(Style::default().fg(color));
            let inner = line.inner(area);
            frame.render_widget(line, area);
            inner
        } else {
            // Nothing else can be scrolled there.
            std::mem::replace(&mut area, whole)
        };
        let lines = Rect {
            width: inner.width.saturating_sub(1),
            ..inner
        };
        let height = usize::from(lines.height);
        let layout = match &self.content {
            Content::Nothing => Layout::default(),
            Content::Message(message) => {
                let style = Style::default().fg(Color::DarkGray);
                frame.render_widget(Paragraph::new(*message).style(style), lines);
                Layout::default()
            }
            Content::Values(values) => layout(
                values,
                &self.shown_at,
                self.chosen.as_ref(),
                lines.width.into(),
                height,
            ),
        };
        let max_scroll = layout.lines.len().saturating_sub(height);
        let mut scroll = self.scroll.min(max_scroll);
        if self.reveals
            && let Some(selected) = layout.selected
        {
            scroll = revealing(&layout.arrays[selected].lines, scroll, height);
        }
        if let Some(geometry) = DetailScrollbarGeometry::new(inner, max_scroll, scroll, height, &[])
        {
            render_detail_scrollbar(frame, &geometry, None);
        }
        let visible = layout.lines.into_iter().skip(scroll).take(height);
        frame.render_widget(Paragraph::new(Text::from_iter(visible)), lines);
        Some(ValuesDrawn {
            area,
            both,
            lines,
            scroll,
            max_scroll,
            arrays: layout.arrays,
            selected: layout.selected,
        })
    }

    /// What [`Self::draw`] returned is on the screen now, in `width` columns for the details and the
    /// variables together.
    pub(super) fn drawn(&mut self, width: u16, drawn: Option<ValuesDrawn>) {
        self.width = Some(width);
        let divided = |drawn: &Option<ValuesDrawn>| drawn.as_ref().and_then(|drawn| drawn.both);
        let is_same = divided(&self.drawn) == divided(&drawn);
        self.drawn = drawn;
        if !is_same {
            // Another size of the screen, or no line any more.
            self.release_divider();
        }
        let size = self.size();
        let Some(drawn) = &self.drawn else {
            return;
        };
        for array in &drawn.arrays {
            let seen = self.seen.entry(array.key.clone()).or_default();
            seen.see(array);
        }
        if self.reveals && drawn.selected.is_some() {
            self.scroll = drawn.scroll;
            self.reveals = !self.is_answered;
        }
        if !self.is_answered {
            return;
        }
        for array in &drawn.arrays {
            let ArrayPlace {
                key, rows, columns, ..
            } = array;
            let Some(wanted) = self.wanted.get(key).copied() else {
                continue;
            };
            let most = columns_of(array.is_board, size);
            let missing_rows = rows.missing(wanted.row, size.rows());
            let missing_columns = columns.missing(wanted.column, most);
            if missing_rows.is_some() || missing_columns.is_some() {
                if let Some(seen) = self.seen.get(key) {
                    set(&mut self.asked, key, seen.start(wanted, size));
                }
                continue;
            }
            // The place at which it stopped, which is before the wanted one at the end.
            if let Some(moved) = self.moved.take_if(|moved| moved.key == *key) {
                let mut stopped = wanted;
                if moved.vertically {
                    stopped.row = rows.shown.start;
                }
                if moved.horizontally {
                    stopped.column = columns.shown.start;
                }
                set(&mut self.wanted, key, stopped);
                set(&mut self.shown_at, key, stopped);
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // What the user does.

    /// The array with the mark, after what the user did since the last drawing.
    fn marked(&self) -> Option<&ArrayPlace> {
        let drawn = self.drawn.as_ref()?;
        let chosen = |array: &&ArrayPlace| Some(&array.key) == self.chosen.as_ref();
        (drawn.arrays.iter().find(chosen)).or_else(|| drawn.arrays.get(drawn.selected?))
    }

    /// `[` and `]`. Returns whether the screen changes, as everything below.
    pub(super) fn select_next(&mut self, is_forward: bool) -> bool {
        let Some(marked) = self.marked().map(|array| array.key.clone()) else {
            return false;
        };
        let arrays = self.drawn.iter().flat_map(|drawn| &drawn.arrays);
        let keys: Vec<_> = arrays.map(|array| &array.key).collect();
        let at = keys.iter().position(|key| **key == marked).unwrap_or(0);
        let next = if is_forward {
            (at + 1).min(keys.len() - 1)
        } else {
            at.saturating_sub(1)
        };
        self.chosen = Some(keys[next].clone());
        self.reveals = true;
        self.changes += 1;
        true
    }

    /// `H`, `J`, `K`, and `L`: moves the array with the mark by half of what is visible of it.
    pub(super) fn move_selected(&mut self, direction: Direction) -> bool {
        let Some(array) = self.marked().cloned() else {
            return false;
        };
        let is_vertical = direction.is_vertical();
        let part = if is_vertical {
            &array.rows
        } else {
            &array.columns
        };
        let mut wanted = self.wanted.get(&array.key).copied().unwrap_or_default();
        let place = if is_vertical {
            &mut wanted.row
        } else {
            &mut wanted.column
        };
        // Several presses before an answer add up.
        let mut moved = (self.moved.clone())
            .filter(|moved| moved.key == array.key)
            .unwrap_or_else(|| Moved::none(array.key.clone()));
        let is_moving = moved.direction_mut(is_vertical);
        let from = if *is_moving { *place } else { part.shown.start };
        let step = ((part.shown.end - part.shown.start) / 2).max(1);
        let to = if !direction.is_forward() {
            from.saturating_sub(step)
        } else if *is_moving || part.has_more_after() {
            from.saturating_add(step).min(part.total.saturating_sub(1))
        } else {
            from
        };
        if to == from {
            return false;
        }
        *is_moving = true;
        *place = to;

        let size = self.size();
        let mut asked = self.asked.get(&array.key).copied().unwrap_or_default();
        if is_vertical {
            asked.row = part.start(to, size.rows());
        } else {
            asked.column = part.start(to, columns_of(array.is_board, size));
        }
        set(&mut self.wanted, &array.key, wanted);
        set(&mut self.asked, &array.key, asked);
        self.moved = Some(moved);
        self.chosen = Some(array.key);
        self.changes += 1;
        true
    }

    /// The mouse, before anything else learns of it: a press anywhere ends what was done with the
    /// line. `at` is the cell, if it is known.
    pub(super) fn move_divider(
        &mut self,
        kind: PointerKind,
        at: Option<(u16, u16)>,
        now: Instant,
    ) -> DividerMoved {
        let Some(both) = self.drawn.as_ref().and_then(|drawn| drawn.both) else {
            return DividerMoved::default();
        };
        // Several events can come between two drawings, so the line is where the last one put it.
        let visible = |it: &Self| {
            let line = it.pane.split.line(both);
            (line, it.divider.look(line))
        };
        let (before, split) = (visible(self), self.pane.split);
        let is_taken = (self.divider).pointer(kind, at, both, &mut self.pane.split, now);
        if self.pane.split != split {
            self.changes += 1;
        }
        DividerMoved {
            is_taken,
            redraws: visible(self) != before,
        }
    }

    /// Nobody holds the line any more. It stays where it is.
    pub(super) fn release_divider(&mut self) {
        self.divider = Divider::default();
    }

    /// A click or the wheel at this cell. `None` if it is not for the variables.
    pub(super) fn pointer(&mut self, kind: PointerKind, column: u16, row: u16) -> Option<bool> {
        let drawn = self.drawn.as_ref()?;
        if !drawn.area.contains((column, row).into()) {
            return None;
        }
        match kind {
            PointerKind::Down(PointerButton::Left) => {
                let line = (drawn.lines.contains((column, row).into()))
                    .then(|| drawn.scroll + usize::from(row - drawn.lines.y));
                let clicked = (drawn.arrays.iter())
                    .find(|array| line.is_some_and(|line| array.lines.contains(&line)))
                    .map(|array| array.key.clone());
                let is_new = clicked.is_some() && clicked != self.chosen;
                if is_new {
                    self.chosen = clicked;
                    self.changes += 1;
                }
                Some(is_new)
            }
            PointerKind::ScrollUp | PointerKind::ScrollDown => {
                let scroll = if kind == PointerKind::ScrollUp {
                    drawn.scroll.saturating_sub(SCROLL_LINES)
                } else {
                    (drawn.scroll + SCROLL_LINES).min(drawn.max_scroll)
                };
                let is_new = scroll != drawn.scroll;
                if is_new {
                    self.scroll = scroll;
                    self.reveals = false;
                    self.changes += 1;
                }
                Some(is_new)
            }
            PointerKind::Down(_) | PointerKind::ScrollLeft | PointerKind::ScrollRight => {
                Some(false)
            }
            // The scrollbar of the details can be dragged across everything.
            PointerKind::Up(_) | PointerKind::Drag(_) | PointerKind::Move => None,
        }
    }
}

/// How many elements of a row of an array are asked for.
fn columns_of(is_board: bool, size: ViewSize) -> u16 {
    if is_board {
        size.width()
    } else {
        size.columns()
    }
}

/// Keeps only places that are not the first element.
fn set(places: &mut BTreeMap<VariableKey, Position>, key: &VariableKey, place: Position) {
    if place == Position::default() {
        places.remove(key);
    } else {
        places.insert(key.clone(), place);
    }
}

/// The first visible line that is nearest to `scroll` and shows `lines`, or their start if there is
/// no room for all of them.
fn revealing(lines: &Range<usize>, scroll: usize, height: usize) -> usize {
    scroll
        .max(lines.end.saturating_sub(height))
        .min(lines.start)
}

#[cfg(test)]
impl DebugValues {
    /// What was drawn last, for the tests of the screen.
    pub(super) fn last_drawn(&self) -> Option<&ValuesDrawn> {
        self.drawn.as_ref()
    }
}

#[cfg(test)]
impl ValuesDrawn {
    pub(super) fn lines(&self) -> Rect {
        self.lines
    }

    pub(super) fn max_scroll(&self) -> usize {
        self.max_scroll
    }
}
