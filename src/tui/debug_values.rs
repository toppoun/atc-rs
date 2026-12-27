//! The variables beside the details of the sample that is debugged: which of them are shown now, and
//! what the user chose to see of them.
//!
//! `page` knows where everything is, `layout` makes the lines, and `asked` what GDB is asked for. This
//! module decides what the lines are made from. Right before each drawing [`DebugValues::update`]
//! looks at the session, and right after it [`DebugValues::drawn`] learns what is on the screen now.
//!
//! **What is on the screen is one answer and one state** ([`Picture`]): the values that GDB read at
//! one moment, and what the user wanted to see at one moment. Nothing of two answers is mixed. Each
//! answer says itself which rows and columns it has, so an index never stands before the value of
//! another one, and the range is always that of the values beside it.
//!
//! **An array moves once its elements are there.** Every time that something changed, the newest state
//! is taken for which the newest answer has everything that is visible: the one of now, the one for
//! which the answer was asked, or the one of the screen. So whoever moves on and on sees at least how
//! far the answers got.
//!
//! **What is shown is never older than it may be.** If that is not the state of now, the screen stays
//! as it is for a moment ([`KEPT`]), counted from when it stopped being what it should be. Only a
//! screen that is nearer to it begins that moment anew, and no answer alone does. The session tells
//! when the program went on. Then the newest answer is drawn for the state of now, and what it does
//! not have says that it is loading. Values of another run are never kept.
//!
//! **Moving the line beside the details asks for nothing.** While it is dragged, the widest area that
//! it can give the variables is asked for, and the drawing takes what fits. So a drag asks twice,
//! when it begins and when it ends, and never for each column.

mod asked;
mod divider;
mod layout;
mod page;
#[cfg(test)]
pub(super) mod program;

use std::collections::VecDeque;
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
    ExecutionGeneration, Question, Reading, Shown, Values, ValuesSnapshot, ValuesStatus,
    ValuesView, VariableKey, ViewSize,
};
use asked::{Asked, Wanted};
use divider::{Divider, Look, MIN_SIDE, Split};
use layout::{Entry, Input, Page, Part};
use page::{Plan, Room, State};

/// How long the screen stays when what should be on it is not there, and how long the values of a
/// stop may take.
const KEPT: Duration = Duration::from_millis(200);

/// How long a program can run before GDB counts as unable to tell of its variables. It is ready for
/// that before the program begins, and atc looks at it many times in a second.
const CONNECTING: Duration = Duration::from_secs(1);

/// How long an array with one dimension tells where it is after a key moved it.
const TOLD: Duration = Duration::from_secs(1);

/// With at least this much for both, the variables are beside the details.
const MIN_WIDTH_FOR_BOTH: u16 = 80;

/// How many lines the wheel moves, as in the details.
const SCROLL_LINES: usize = super::DETAIL_SCROLL_LINES;

/// Of how many views it is known with which state they were asked for.
const MAX_REQUESTS: usize = 16;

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

/// What stays until atc ends, also when another view takes the place of this one.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct ValuesPreferences {
    pane: ValuesPane,
    /// What the user chose to see of the variables of each source.
    sources: Vec<(SampleId, State)>,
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

/// What GDB read at one moment.
#[derive(Debug, Clone)]
struct Answer {
    values: Arc<Values>,
    /// The session and its run.
    run: (u64, ExecutionGeneration),
    to: Question,
}

/// What the user wants to see. The number is another one after every change.
#[derive(Debug, Default, Clone)]
struct Version {
    number: u64,
    state: State,
}

/// What is on the screen.
#[derive(Debug)]
struct Picture {
    answer: Answer,
    version: Version,
    /// The newest version of which everything was on the screen.
    whole: u64,
    /// Something of it is not there, and nothing else could be shown any longer.
    is_late: bool,
    /// Since when it is not what should be on the screen.
    old_since: Option<Instant>,
    /// When the program was seen last at the stop of the answer.
    seen_at: Instant,
}

/// What there is to show, as far as the session is concerned.
#[derive(Debug, Clone)]
enum Content {
    Nothing,
    Message(&'static str),
    Values {
        answer: Answer,
        /// The program went on after that stop.
        left: Option<Instant>,
    },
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
    /// What has a name there. The places are counted from the first line and the first column.
    entries: Vec<Entry>,
    scroll: usize,
    max_scroll: usize,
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
    /// The source whose variables everything below is about. The next session of it goes on with
    /// what the user chose.
    source: Option<SampleId>,
    /// The same of every other source, until atc ends.
    others: Vec<(SampleId, State)>,
    /// There is something to show variables of.
    is_open: bool,
    /// What the user wants to see. That can be on its way.
    wanted: Version,
    /// Arrays that were moved to the side since they were drawn at the place that the user wants.
    /// That place can be behind the last one at which they can begin.
    moving: Vec<VariableKey>,
    /// The array with one dimension that tells since then where it is.
    told: Option<(VariableKey, Instant)>,
    /// `None` while they are not visible.
    asked: Option<Asked>,
    /// What was asked for before the line was dragged.
    asked_before: Option<Asked>,
    /// The last views with what the user wanted then, the newest one at the end, and the session
    /// that counts them.
    requests: VecDeque<(u64, Version)>,
    session: Option<u64>,
    /// The newest values of the source, also after they were gone from the screen. They tell only how
    /// long the arrays are.
    known: Option<Arc<Values>>,
    /// In the place of the variables.
    message: Option<&'static str>,
    picture: Option<Picture>,
    /// The program runs since then, and GDB has not told of itself.
    unconnected: Option<Instant>,
    /// The width of the area for the details and the variables together, once it was drawn.
    width: Option<u16>,
    /// The lines of the variables when they were drawn last.
    room: Room,
    drawn: Option<ValuesDrawn>,
    /// Counts what the user did here.
    changes: u64,
}

impl DebugValues {
    pub(super) fn preferences(&self) -> ValuesPreferences {
        let mut sources = self.others.clone();
        if let Some(source) = &self.source {
            sources.push((source.clone(), self.wanted.state.clone()));
        }
        ValuesPreferences {
            pane: self.pane,
            sources,
        }
    }

    /// For a view that has not shown any variables.
    pub(super) fn set_preferences(&mut self, preferences: ValuesPreferences) {
        self.pane = preferences.pane;
        self.others = preferences.sources;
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
        let look = |it: &Self| {
            let picture = it.picture.as_ref().map(|picture| {
                let values = Arc::as_ptr(&picture.answer.values);
                (values, picture.version.number, picture.is_late)
            });
            (it.message, picture, it.told.is_some())
        };
        let before = look(self);
        self.is_open = sample.is_some();
        if let Some(sample) = sample {
            self.show_source(sample);
        }
        let mut asks = self.ask(hub);
        let snapshot = hub.values().filter(|_| self.is_visible());
        // Nothing is on its way if this is the answer to what was asked for last.
        let is_answered = (snapshot.as_ref()).is_some_and(|(_, snapshot)| snapshot.is_answered);
        let content = match snapshot {
            Some((session, snapshot)) => {
                self.content_of(session, snapshot, hub.program_runs(), now)
            }
            None => {
                self.unconnected = None;
                Content::Nothing
            }
        };
        self.message = None;
        match content {
            Content::Nothing => self.picture = None,
            Content::Message(message) => {
                self.picture = None;
                self.message = Some(message);
            }
            Content::Values { answer, left } => {
                let is_known =
                    (self.known.as_ref()).is_some_and(|known| Arc::ptr_eq(known, &answer.values));
                if !is_known {
                    self.known = Some(Arc::clone(&answer.values));
                    asks |= self.ask(hub);
                }
                self.choose(answer, left, asks || !is_answered, now);
            }
        }
        (self.told).take_if(|(_, since)| now.saturating_duration_since(*since) >= TOLD);
        look(self) != before
    }

    /// The variables of `sample` are shown from now on.
    fn show_source(&mut self, sample: &SampleId) {
        if (self.source.as_ref()).is_some_and(|source| source.has_source_of(sample)) {
            return;
        }
        let known = (self.others.iter()).position(|(source, _)| source.has_source_of(sample));
        let state = known.map_or_else(State::default, |at| self.others.swap_remove(at).1);
        let wanted = Version {
            number: self.wanted.number + 1,
            state,
        };
        let before = std::mem::replace(&mut self.wanted, wanted);
        if let Some(source) = self.source.replace(sample.clone()) {
            self.others.push((source, before.state));
        }
        self.moving.clear();
        self.told = None;
        self.asked = None;
        self.asked_before = None;
        self.requests.clear();
        self.known = None;
        self.message = None;
        self.picture = None;
        self.unconnected = None;
        self.drawn = None;
        self.changes += 1;
    }

    /// The width of the lines, or the most that they can get while the line beside them is dragged.
    fn line_width(&self) -> u16 {
        let width = self.width.unwrap_or_default();
        let is_dragged = self.divider.is_dragged();
        (self.pane).line_width(self.place(width), width, is_dragged)
    }

    /// Asks for what is visible, if that was not asked for. Returns whether it is anything new.
    fn ask(&mut self, hub: &DebugHub) -> bool {
        if self.is_visible() {
            let width = self.line_width();
            let wanted = Wanted {
                values: self.known.as_deref(),
                state: &self.wanted.state,
                room: Room {
                    width: width.into(),
                    ..self.room
                },
                size: ViewSize::of_area(width),
            };
            let is_enough = |asked: &Asked| asked.is_enough(wanted);
            if !self.asked.as_ref().is_some_and(is_enough) {
                let is_dragged = self.divider.is_dragged();
                // The line is back where it was.
                let before = (self.asked_before)
                    .take_if(|_| !is_dragged)
                    .filter(is_enough);
                let asked = before.unwrap_or_else(|| Asked::new(wanted));
                let last = self.asked.replace(asked);
                if is_dragged && self.asked_before.is_none() {
                    self.asked_before = last;
                }
            }
        } else {
            self.asked = None;
            self.asked_before = None;
        }
        let view = (self.asked.as_ref()).map_or_else(ValuesView::default, |it| it.view.clone());
        // Also what was asked for already: the next session has not heard of it.
        let Some((session, number)) = hub.show_values(view) else {
            return false;
        };
        if self.session.replace(session) != Some(session) {
            self.requests.clear();
        }
        let is_new = (self.requests.back()).is_none_or(|(last, _)| *last != number);
        if is_new {
            if self.requests.len() == MAX_REQUESTS {
                self.requests.pop_front();
            }
            self.requests.push_back((number, self.wanted.clone()));
        }
        is_new
    }

    fn content_of(
        &mut self,
        session: u64,
        snapshot: ValuesSnapshot,
        program_runs: bool,
        now: Instant,
    ) -> Content {
        let is_over = |since: Instant, limit| now.saturating_duration_since(since) >= limit;
        self.unconnected = (program_runs && snapshot.status == ValuesStatus::Connecting)
            .then(|| self.unconnected.unwrap_or(now));
        let (run, to) = ((session, snapshot.generation), snapshot.answer_to);
        let values = |values: Arc<Values>, left: Option<Instant>| {
            to.map_or(Content::Nothing, |to| Content::Values {
                answer: Answer { values, run, to },
                left,
            })
        };
        match (snapshot.reading, snapshot.status) {
            (Reading::Current(current), _) => values(current, None),
            (Reading::Failed, _) | (_, ValuesStatus::Unavailable) => {
                Content::Message(NOT_AVAILABLE)
            }
            (Reading::Nothing, _) | (_, ValuesStatus::Exited) => Content::Nothing,
            (Reading::Awaited { since, last }, _) if !is_over(since, KEPT) => {
                last.map_or(Content::Nothing, |last| values(last, Some(since)))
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

    /// Decides what is on the screen of `answer`, the newest one, or whether the screen stays as it
    /// is. If the program went on after it, that was at `left`. `is_coming` tells that there will be
    /// another one.
    fn choose(&mut self, answer: Answer, left: Option<Instant>, is_coming: bool, now: Instant) {
        let earliest = |a: Option<Instant>, b: Option<Instant>| a.into_iter().chain(b).min();
        let mut old = (self.picture.take()).filter(|picture| picture.answer.run == answer.run);
        if let Some(picture) = &mut old {
            let is_same_stop = picture.answer.to.stop == answer.to.stop;
            if is_same_stop && left.is_none() {
                picture.seen_at = now;
            } else {
                // The program can have stopped several times since the last look at it.
                let went_on = left.filter(|_| is_same_stop).unwrap_or(picture.seen_at);
                picture.old_since = earliest(picture.old_since, Some(went_on));
            }
        }

        let covers = |version: &Version| layout::covers(&answer.values, &version.state, self.room);
        let is_wanted = covers(&self.wanted);
        let found = if is_wanted {
            Some(self.wanted.clone())
        } else {
            let request = (self.requests.iter()).find(|(number, _)| *number == answer.to.view);
            let mut versions: Vec<_> = (request.map(|(_, version)| version).into_iter())
                .chain(old.as_ref().map(|picture| &picture.version))
                .collect();
            // At one stop nothing goes back to a state before one that was there as a whole.
            let same = (old.as_ref()).filter(|it| it.answer.to.stop == answer.to.stop);
            let least = same.map_or(0, |picture| picture.whole);
            versions.retain(|version| version.number >= least);
            versions.sort_by_key(|version| std::cmp::Reverse(version.number));
            versions.into_iter().find(|it| covers(it)).cloned()
        };
        // Nobody asks for less than what is answered.
        while (self.requests.front()).is_some_and(|(number, _)| *number < answer.to.view) {
            self.requests.pop_front();
        }

        let whole = old.as_ref().map_or(0, |picture| picture.whole);
        // The screen gets nearer to what the user wants. Only that begins the time anew, and never
        // an answer alone.
        let is_nearer = (found.as_ref()).is_some_and(|version| version.number > whole);
        let since = match (is_wanted, is_nearer) {
            (true, _) => left,
            (false, true) => left.or(Some(now)),
            (false, false) => {
                let since = old.as_ref().and_then(|picture| picture.old_since);
                earliest(since, left.or(Some(now)))
            }
        };
        let is_over = !is_coming
            || since.is_some_and(|since| now.saturating_duration_since(since) >= KEPT)
            || !is_nearer && old.as_ref().is_some_and(|picture| picture.is_late);
        self.picture = Some(match (found, old) {
            (Some(version), _) if is_wanted || !is_over => Picture {
                whole: whole.max(version.number),
                version,
                is_late: false,
                old_since: since,
                seen_at: now,
                answer,
            },
            (None, Some(picture)) if !is_over => Picture {
                old_since: since,
                ..picture
            },
            // What is missing has its place, which stays empty for as long as it can still come.
            _ => Picture {
                whole,
                version: self.wanted.clone(),
                is_late: is_over,
                old_since: since,
                seen_at: now,
                answer,
            },
        });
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
        let page = match (&self.picture, self.message) {
            (Some(picture), _) => layout::page(Input {
                values: &picture.answer.values,
                state: &picture.version.state,
                room: room_of(lines),
                is_late: picture.is_late,
                told: self.told.as_ref().map(|(key, _)| key),
            }),
            (None, message) => {
                let style = Style::default().fg(Color::DarkGray);
                frame.render_widget(Paragraph::new(message.unwrap_or("")).style(style), lines);
                Page::default()
            }
        };
        let height = usize::from(lines.height);
        // The page can end above the bottom: what is at the top stays there when it gets shorter.
        let max_scroll = page.total.saturating_sub(height).max(page.scroll);
        if let Some(geometry) =
            DetailScrollbarGeometry::new(inner, max_scroll, page.scroll, height, &[])
        {
            render_detail_scrollbar(frame, &geometry, None);
        }
        frame.render_widget(Paragraph::new(Text::from(page.lines)), lines);
        Some(ValuesDrawn {
            area,
            both,
            lines,
            entries: page.entries,
            scroll: page.scroll,
            max_scroll,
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
        let Some(drawn) = &self.drawn else {
            return;
        };
        self.room = room_of(drawn.lines);
        // An array that was moved past its end stopped before that. That is the place from which the
        // next key goes on. One that only became shorter is where it was once it is long again.
        let is_wanted = |picture: &&mut Picture| {
            picture.version.number == self.wanted.number && picture.old_since.is_none()
        };
        if let Some(picture) = self.picture.as_mut().filter(is_wanted) {
            self.moving.retain(|key| {
                let Some(entry) = drawn.entries.iter().find(|entry| entry.is_of(key)) else {
                    return true;
                };
                for state in [&mut self.wanted.state, &mut picture.version.state] {
                    let mut array = state.array(key);
                    if entry.columns.total > 0 {
                        array.column = entry.columns.shown.start;
                    }
                    state.set_array(key, array);
                }
                false
            });
        }
    }

    // -----------------------------------------------------------------------------------------
    // What the user does. Everything here changes only what is wanted, and looks only at lengths and
    // at what was drawn last, so that many events before the next drawing take no time.

    /// The user changed what they want to see.
    fn changed(&mut self) -> bool {
        self.wanted.number += 1;
        self.changes += 1;
        true
    }

    /// The array that the keys move: the one that is selected, or the first one on the screen.
    /// `None` if that one is folded.
    fn keyed(&self, plan: &Plan<'_>) -> Option<VariableKey> {
        let state = &self.wanted.state;
        let arrays = || plan.blocks.iter().filter(|block| block.array().is_some());
        let key = |block: &page::Block<'_>| block.array().map(|array| array.key.clone());
        let selected = arrays().find(|block| key(block) == state.selected);
        if let Some(block) = selected {
            return key(block).filter(|_| !block.is_folded);
        }
        let scroll = state.scroll(plan);
        let screen = scroll..scroll + self.room.height;
        key(arrays().find(|block| block.is_in(&screen) && !block.is_folded)?)
    }

    /// `[` and `]`. Returns whether the screen changes, as everything below.
    pub(super) fn select_next(&mut self, is_forward: bool) -> bool {
        let Some(picture) = &self.picture else {
            return false;
        };
        let state = &mut self.wanted.state;
        let plan = Plan::new(&picture.answer.values, state, self.room);
        let scroll = state.scroll(&plan);
        let screen = scroll..scroll + self.room.height;
        let arrays: Vec<_> = (plan.blocks.iter())
            .filter_map(|block| Some((block, &block.array()?.key)))
            .collect();
        let selected = (arrays.iter()).position(|(_, key)| Some(*key) == state.selected.as_ref());
        let next = match selected {
            Some(at) if is_forward => (at + 1).min(arrays.len() - 1),
            Some(at) => at.saturating_sub(1),
            // The one that the other keys would move.
            None => (arrays.iter())
                .position(|(block, _)| block.is_in(&screen))
                .unwrap_or(0),
        };
        let Some((block, key)) = arrays.get(next) else {
            return false;
        };
        state.selected = Some((*key).clone());
        // Into view, if it is not: all of it, or its start.
        let line = scroll
            .max(block.end().saturating_sub(self.room.height))
            .min(block.start);
        if line != scroll {
            state.scroll_to(&plan, line);
        }
        self.changed()
    }

    /// `H`, `J`, `K`, and `L`: moves an array by half of what is visible of it, and selects it.
    pub(super) fn move_selected(&mut self, direction: Direction, now: Instant) -> bool {
        let Some(picture) = &self.picture else {
            return false;
        };
        let values = Arc::clone(&picture.answer.values);
        let plan = Plan::new(&values, &self.wanted.state, self.room);
        let Some(key) = self.keyed(&plan) else {
            return false;
        };
        let step = |from: u64, count: u64, last: u64| {
            let step = (count / 2).max(1);
            if direction.is_forward() {
                from.saturating_add(step).min(last.max(from))
            } else {
                from.saturating_sub(step)
            }
        };
        if direction.is_vertical() {
            let Some(block) = plan.find(&page::BlockKey::Variable(key.clone())) else {
                return false;
            };
            let (first, count) = (block.rows.start, block.rows.end - block.rows.start);
            let total = block
                .array()
                .and_then(|array| page::total_rows(&array.value));
            let to = step(first, count, total.unwrap_or(0).saturating_sub(count));
            if to == first {
                return false;
            }
            let state = &mut self.wanted.state;
            state.change_array(&values, self.room, &key, |array| array.row = to);
        } else {
            let Some((columns, is_line)) = self.columns_of(&key) else {
                return false;
            };
            let mut array = self.wanted.state.array(&key);
            // Several presses before the next drawing add up.
            let is_moving = self.moving.contains(&key);
            let from = if is_moving {
                array.column
            } else {
                columns.shown.start
            };
            let count = columns.shown.end - columns.shown.start;
            let has_more = is_moving || columns.shown.end < columns.total;
            let last = if has_more {
                columns.total.saturating_sub(1)
            } else {
                from
            };
            let to = step(from, count, last);
            if to == from {
                return false;
            }
            array.column = to;
            self.wanted.state.set_array(&key, array);
            if !is_moving {
                self.moving.push(key.clone());
            }
            if is_line {
                self.told = Some((key.clone(), now));
            }
        }
        self.wanted.state.selected = Some(key);
        self.changed()
    }

    /// Which columns the screen shows of an array, or would if it was there, and whether the array
    /// has only one dimension.
    fn columns_of(&self, key: &VariableKey) -> Option<(Part, bool)> {
        let picture = self.picture.as_ref()?;
        let state = &picture.version.state;
        let plan = Plan::new(&picture.answer.values, state, self.room);
        let block = plan.find(&page::BlockKey::Variable(key.clone()))?;
        let scroll = state.scroll(&plan);
        let screen = scroll..scroll + self.room.height;
        let array = block.array()?;
        let measured = layout::measure(block, array, state, self.room, &screen)?;
        let is_line = matches!(array.value, Shown::Row { .. });
        Some((measured.columns, is_line))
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
            PointerKind::Down(PointerButton::Left) => Some(self.click(column, row)),
            PointerKind::ScrollUp | PointerKind::ScrollDown => {
                let Some(picture) = &self.picture else {
                    return Some(false);
                };
                let state = &mut self.wanted.state;
                let plan = Plan::new(&picture.answer.values, state, self.room);
                let from = state.scroll(&plan);
                let to = if kind == PointerKind::ScrollUp {
                    from.saturating_sub(SCROLL_LINES)
                } else {
                    (from + SCROLL_LINES).min(plan.max_scroll().max(from))
                };
                if to == from {
                    return Some(false);
                }
                state.scroll_to(&plan, to);
                Some(self.changed())
            }
            PointerKind::Down(_) | PointerKind::ScrollLeft | PointerKind::ScrollRight => {
                Some(false)
            }
            // The scrollbar of the details can be dragged across everything.
            PointerKind::Up(_) | PointerKind::Drag(_) | PointerKind::Move => None,
        }
    }

    /// The name of an array or of a function folds and opens it. A click on the rest of an array
    /// selects it.
    fn click(&mut self, column: u16, row: u16) -> bool {
        let (Some(drawn), Some(picture)) = (&self.drawn, &self.picture) else {
            return false;
        };
        if !drawn.lines.contains((column, row).into()) {
            return false;
        }
        let column = usize::from(column - drawn.lines.x);
        let line = usize::from(row - drawn.lines.y);
        let Some(entry) = drawn.entries.iter().find(|entry| entry.has(line)) else {
            return false;
        };
        let is_name = entry.head == Some(line) && column < entry.name_end;
        let state = &mut self.wanted.state;
        if let page::BlockKey::Variable(key) = &entry.block {
            let is_selected = state.selected.as_ref() == Some(key);
            if !entry.is_array || is_selected && !is_name {
                return false;
            }
            state.selected = Some(key.clone());
        }
        if is_name {
            state.toggle(&picture.answer.values, self.room, &entry.block);
        } else if !entry.is_array {
            return false;
        }
        self.changed()
    }
}

fn room_of(lines: Rect) -> Room {
    Room {
        width: lines.width.into(),
        height: lines.height.into(),
    }
}

impl Entry {
    fn is_of(&self, key: &VariableKey) -> bool {
        matches!(&self.block, page::BlockKey::Variable(block) if block == key)
    }

    /// Whether this line of the screen is its name or one of its rows.
    fn has(&self, line: usize) -> bool {
        self.lines.contains(&line)
    }
}

#[cfg(test)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
impl DebugValues {
    /// What was drawn last, for the tests of the screen.
    pub(super) fn last_drawn(&self) -> Option<&ValuesDrawn> {
        self.drawn.as_ref()
    }
}

#[cfg(test)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
impl ValuesDrawn {
    pub(super) fn lines(&self) -> Rect {
        self.lines
    }

    pub(super) fn max_scroll(&self) -> usize {
        self.max_scroll
    }

    /// What is on the screen of this variable.
    pub(super) fn entry(&self, key: &VariableKey) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.is_of(key))
    }
}
