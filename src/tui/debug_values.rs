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
//! **What is new never waits for what is coming.** An answer can have values that only another one
//! brings ([`Shown::Coming`](crate::debugger::Shown::Coming)). It is drawn all the same, and the place
//! of those is empty at first and says after a moment that it is loading ([`Waits`]). Only whoever
//! moves something while the program stands keeps what was there for that moment: that is not old.
//!
//! **Moving the line beside the details asks for nothing.** While it is dragged, the widest area that
//! it can give the variables is asked for, and the drawing takes what fits. So a drag asks twice,
//! when it begins and when it ends, and never for each column.
//!
//! `bars` is what the mouse does, and `steady` keeps the columns in their place meanwhile. Both are
//! about now, whatever answer is on the screen. Bars show where the user wants to be, and the numbers
//! beside them tell what is there.

mod asked;
mod bars;
mod divider;
pub(super) mod layout;
mod page;
#[cfg(test)]
pub(super) mod program;
mod steady;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::Text;
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};

use super::debug_hub::DebugHub;
use super::debug_view::SampleId;
use super::detail_scrollbar::render_detail_scrollbar;
use super::terminal::PointerKind;
use crate::debugger::{
    ExecutionGeneration, Question, Reading, Values, ValuesSnapshot, ValuesStatus, ValuesView,
    VariableKey, ViewSize,
};
use asked::{Asked, Wanted};
use bars::{Lit, Mouse, Pointed};
use divider::{Divider, Look, MIN_SIDE, Split};
use layout::{Active, Entry, Input, Page};
use page::{Column, Plan, Room, State};
use steady::{Mover, Steady};

/// How long the screen stays when what should be on it is not there, and how long the values of a
/// stop may take.
const KEPT: Duration = Duration::from_millis(200);

/// How long GDB can be silent until nobody believes any more that what is missing comes. While it is at
/// work it says so once in a second.
const GIVEN_UP: Duration = Duration::from_secs(10);

/// How long a program can run before GDB counts as unable to tell of its variables. It is ready for
/// that before the program begins, and atc looks at it many times in a second.
const CONNECTING: Duration = Duration::from_secs(1);

/// How long an array with one dimension tells where it is after a key moved it.
const TOLD: Duration = Duration::from_secs(1);

/// With at least this much for both, the variables are beside the details.
const MIN_WIDTH_FOR_BOTH: u16 = 80;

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

/// The variables of which something would be on the screen that is not there. Whether the program goes
/// on meanwhile makes no difference, so that whoever holds `F10` down sees as well what is missing.
pub(super) type Waits = BTreeMap<VariableKey, Wait>;

#[derive(Debug, Clone, Copy)]
pub(super) struct Wait {
    since: Instant,
    /// It says that it is loading. That ends only when it is there.
    pub(super) is_told: bool,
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

#[derive(Debug, Default)]
pub(super) struct DebugValues {
    pane: ValuesPane,
    divider: Divider,
    /// The terminal shows underlines that have a colour.
    has_underline_colors: bool,
    mouse: Mouse,
    /// A window is over the variables.
    is_covered: bool,
    steady: Steady,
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
    /// The user moved the page since the last question. Arrays that are not there now are where they
    /// left them no more.
    is_scrolled: bool,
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
    waits: Waits,
    /// GDB has not told anything since then, and was not asked for anything new, although something on
    /// the screen is missing.
    silent: Option<Instant>,
    is_given_up: bool,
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

    /// Not every terminal shows an underline that has a colour.
    pub(super) fn set_underline_colors(&mut self, are_shown: bool) {
        self.has_underline_colors = are_shown;
    }

    /// `V`
    pub(super) fn toggle(&mut self) {
        self.pane.toggle(self.width.unwrap_or(MIN_WIDTH_FOR_BOTH));
        self.lose_mouse();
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
            let told = it.waits.iter().filter(|(_, wait)| wait.is_told);
            let told = told.map(|(key, _)| key.clone()).collect::<Vec<_>>();
            (it.message, picture, it.told.is_some(), told, it.is_given_up)
        };
        let before = look(self);
        self.is_open = sample.is_some();
        if let Some(sample) = sample {
            self.show_source(sample);
        }
        let moves = self.steady.settle(now) | self.pull(now) | self.end_turn(now);
        let shown = self.shown_values();
        self.fit_places();
        let mut asks = self.ask(hub);
        let snapshot = hub.values().filter(|_| self.is_visible());
        // Nothing is on its way if this is the answer to what was asked for last.
        let is_answered = (snapshot.as_ref()).is_some_and(|(_, snapshot)| snapshot.is_answered);
        let heard_at = snapshot.as_ref().map(|(_, snapshot)| snapshot.heard_at);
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
            Content::Nothing => {
                self.picture = None;
                self.check_held(None);
            }
            Content::Message(message) => {
                self.picture = None;
                self.message = Some(message);
                // Whether what is held is still there is known at the next stop.
                if message != RUNNING {
                    self.check_held(None);
                }
            }
            Content::Values { answer, left } => {
                let is_known =
                    (self.known.as_ref()).is_some_and(|known| Arc::ptr_eq(known, &answer.values));
                if !is_known {
                    self.known = Some(Arc::clone(&answer.values));
                    self.fit_places();
                    self.check_held(Some(&answer));
                    asks |= self.ask(hub);
                }
                self.choose(answer.clone(), left, asks || !is_answered, now);
                if !is_known && self.follow_values(now) {
                    asks |= self.ask(hub);
                    self.choose(answer, left, true, now);
                }
            }
        }
        self.wait(heard_at.filter(|_| !asks), now);
        // What came before can be on the screen only now, in the place of the stop before.
        if let Some(picture) = &self.picture
            && !shown.is_some_and(|shown| Arc::ptr_eq(&shown, &picture.answer.values))
        {
            let answer = picture.answer.clone();
            self.check_held(Some(&answer));
        }
        (self.told).take_if(|(_, since)| now.saturating_duration_since(*since) >= TOLD);
        look(self) != before || moves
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
        self.lose_mouse();
        self.steady = Steady::default();
        self.told = None;
        self.asked = None;
        self.asked_before = None;
        self.requests.clear();
        self.known = None;
        self.message = None;
        self.picture = None;
        self.waits.clear();
        self.silent = None;
        self.is_given_up = false;
        self.unconnected = None;
        self.drawn = None;
        self.changes += 1;
    }

    /// An array whose elements come in another order now begins from the start, so that nobody waits
    /// for the place where it was, or takes what is there for what was there before.
    fn fit_places(&mut self) {
        let Some(values) = &self.known else {
            return;
        };
        let fitted = self.wanted.state.fit(values);
        if fitted.is_empty() {
            return;
        }
        for key in &fitted {
            self.steady.forget(key);
        }
        self.moving.retain(|key| !fitted.contains(key));
        self.wanted.number += 1;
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
                steady: &self.steady,
                size: ViewSize::of_area(width),
            };
            let is_enough = |asked: &Asked| asked.is_enough(wanted);
            if !self.asked.as_ref().is_some_and(is_enough) {
                let is_dragged = self.divider.is_dragged();
                // The line is back where it was.
                let before = (self.asked_before)
                    .take_if(|_| !is_dragged)
                    .filter(is_enough);
                let last = self.asked.as_ref().filter(|_| !self.is_scrolled);
                let asked = before.unwrap_or_else(|| Asked::new(wanted, last));
                self.is_scrolled = false;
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

        let gaps = |values: &Values, version: &Version| {
            layout::gaps(values, &version.state, self.room, &self.steady)
        };
        // Only if the user moves something at one stop do the values stay that were there. Without that
        // they can be other ones now: the program can be changed while it stands.
        let moved = (old.as_ref()).filter(|picture| {
            picture.answer.to.stop == answer.to.stop && picture.version.number != self.wanted.number
        });
        let empty = moved.map(|picture| gaps(&picture.answer.values, &picture.version).coming);
        let may_be_empty =
            |key: &VariableKey| empty.as_ref().is_none_or(|empty| empty.contains(key));
        let covers = |version: &Version| {
            let gaps = gaps(&answer.values, version);
            gaps.is_read() && gaps.coming.iter().all(may_be_empty)
        };
        let is_coming = is_coming || !gaps(&answer.values, &self.wanted).coming.is_empty();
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
            // They can be from before an array became another one.
            let mut fitted = versions.into_iter().map(|version| {
                let mut version = version.clone();
                version.state.fit(&answer.values);
                version
            });
            fitted.find(covers)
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

    /// Counts how long each place on the screen has been empty. `heard_at` is when GDB told something
    /// last, without one if it was asked for something new right now.
    fn wait(&mut self, heard_at: Option<Instant>, now: Instant) {
        let gaps = self.picture.as_ref().map(
            |Picture {
                 answer, version, ..
             }| {
                layout::gaps(&answer.values, &version.state, self.room, &self.steady)
            },
        );
        let is_late = self.picture.as_ref().is_some_and(|picture| picture.is_late);
        let layout::Gaps { coming, unread, .. } = gaps.unwrap_or_default();
        // As long as it is not late, something else is on its way to the screen.
        let unread = unread.iter().filter(|_| is_late);
        let missing: Vec<_> = coming.iter().chain(unread).collect();
        self.waits.retain(|key, _| missing.contains(&key));
        for key in missing {
            let wait = self.waits.entry(key.clone()).or_insert(Wait {
                since: now,
                is_told: false,
            });
            wait.is_told |= is_late || now.saturating_duration_since(wait.since) >= KEPT;
        }
        self.steady.wait(coming);

        let is_waiting = is_late || !self.waits.is_empty();
        let silent = self.silent.filter(|_| heard_at.is_some()).unwrap_or(now);
        let silent = heard_at.map_or(silent, |heard_at| silent.max(heard_at));
        self.silent = is_waiting.then_some(silent);
        self.is_given_up = is_waiting && now.saturating_duration_since(silent) >= GIVEN_UP;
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
        let page = |lit: Option<&Lit>| match &self.picture {
            Some(picture) => layout::page(Input {
                values: &picture.answer.values,
                state: &picture.version.state,
                room: room_of(lines),
                steady: &self.steady,
                is_late: picture.is_late,
                waits: &self.waits,
                is_given_up: self.is_given_up,
                active: lit.map(|lit| Active {
                    block: &lit.block,
                    is_held: lit.is_held,
                }),
                told: self.told.as_ref().map(|(key, _)| key),
            }),
            None => Page::default(),
        };
        let height = usize::from(lines.height);
        let drawn = |page: &mut Page| ValuesDrawn {
            area,
            both,
            lines,
            entries: std::mem::take(&mut page.entries),
            scroll: page.scroll,
            // The page can end above the bottom: what is at the top stays there when it gets shorter.
            max_scroll: page.total.saturating_sub(height).max(page.scroll),
        };
        let lit = |drawn: &ValuesDrawn| self.lit(drawn).filter(|_| !is_covered);
        let before = self.drawn.as_ref().and_then(lit);
        let mut page_now = page(before.as_ref());
        let mut drawn_now = drawn(&mut page_now);
        let mut lit_now = lit(&drawn_now);
        // What is below the mouse can be something else now.
        let block = |lit: &Option<Lit>| lit.as_ref().map(|lit| lit.block.clone());
        if block(&lit_now) != block(&before) {
            page_now = page(lit_now.as_ref());
            drawn_now = drawn(&mut page_now);
            lit_now = lit(&drawn_now);
        }
        if let Some(message) = self.message.filter(|_| self.picture.is_none()) {
            let style = Style::default().fg(Color::DarkGray);
            frame.render_widget(Paragraph::new(message).style(style), lines);
        }
        frame.render_widget(Paragraph::new(Text::from(page_now.lines)), lines);
        let (scroll, last) = (self.wanted_scroll()).unwrap_or((0, 0));
        if let Some(bar) = drawn_now.page_bar(scroll, last) {
            render_detail_scrollbar(frame, &bar, None);
        }
        self.draw_bars(frame.buffer_mut(), &drawn_now, lit_now.as_ref());
        if !is_covered {
            self.light_page_bar(frame.buffer_mut(), &drawn_now);
        }
        Some(drawn_now)
    }

    /// What [`Self::draw`] returned is on the screen now, in `width` columns for the details and the
    /// variables together.
    pub(super) fn drawn(&mut self, width: u16, drawn: Option<ValuesDrawn>) {
        self.width = Some(width);
        let divided = |drawn: &Option<ValuesDrawn>| drawn.as_ref().and_then(|drawn| drawn.both);
        let is_same = divided(&self.drawn) == divided(&drawn);
        let lines = |drawn: &Option<ValuesDrawn>| drawn.as_ref().map(|drawn| drawn.lines);
        let has_same_lines = lines(&self.drawn) == lines(&drawn);
        self.drawn = drawn;
        if !is_same {
            // Another size of the screen, or no line any more.
            self.divider = Divider::default();
        }
        if !has_same_lines {
            self.mouse.lose();
            self.steady.release();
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
                if self.waits.contains_key(key) {
                    return true; // Nobody knows yet where it ends.
                }
                let Some(entry) = drawn.entries.iter().find(|entry| entry.is_of(key)) else {
                    return true;
                };
                let columns = &entry.columns;
                let column = if entry.is_bits && columns.shown.end == columns.total {
                    // The bit 0 stays where it is, also when the area gets narrower.
                    Column::LAST
                } else {
                    Column::From(columns.shown.start)
                };
                for state in [&mut self.wanted.state, &mut picture.version.state] {
                    let mut array = state.array(key);
                    if columns.total > 0 {
                        array.set_column(column, entry.is_bits);
                    }
                    state.set_array(key, array);
                    state.note_orders(&picture.answer.values);
                }
                false
            });
        }
        let mut moving = Vec::new();
        for (key, entry) in drawn.tables() {
            if self.steady.drawn(key, &entry.widths) {
                moving.push(key.clone());
            }
        }
        for key in moving {
            self.keep_columns(Some(&key));
        }
    }

    /// The rows of `array` move up or down, or the whole page does (`is_page`), as far as everything
    /// is concerned that was drawn last. The columns stay where they are meanwhile.
    fn rows_move(&mut self, array: Option<&VariableKey>, is_page: bool, mover: Mover) {
        let Some(drawn) = &self.drawn else {
            return;
        };
        if let Some(key) = array {
            let entry = drawn.entries.iter().find(|entry| entry.is_of(key));
            let widths = entry.map(|entry| entry.widths.clone());
            (self.steady).array_moves(key, widths.unwrap_or_default(), mover);
        }
        if is_page {
            let tables = drawn.tables();
            let widths = tables.map(|(key, entry)| (key.clone(), entry.widths.clone()));
            self.steady.page_moves(widths, mover);
        }
        self.keep_columns(array.filter(|_| !is_page));
    }

    /// The first column of an array stays the first one from now on, or that of every array that was
    /// drawn.
    fn keep_columns(&mut self, only: Option<&VariableKey>) {
        let (Some(drawn), Some(picture)) = (&self.drawn, &mut self.picture) else {
            return;
        };
        if picture.is_late {
            return;
        }
        for (key, entry) in drawn.tables() {
            if only.is_some_and(|only| only != key) {
                continue;
            }
            // Where the user wants to see another place, that comes first.
            let shown = picture.version.state.array(key);
            let others = self.requests.iter_mut().map(|(_, version)| version);
            for version in others.chain([&mut self.wanted, &mut picture.version]) {
                let mut array = version.state.array(key);
                if array.has_column_of(&shown) {
                    let columns = &entry.columns;
                    array.keep(columns.shown.start, columns.total, self.room.width);
                    version.state.set_array(key, array);
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // What the user does. Everything here changes only what is wanted, and looks only at lengths and
    // at what was drawn last, so that many events before the next drawing take no time.

    /// The user changed what they want to see.
    fn changed(&mut self) -> bool {
        if let Some(values) = self.shown_values() {
            self.wanted.state.note_orders(&values);
        }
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
        let values = Arc::clone(&picture.answer.values);
        let state = &self.wanted.state;
        let plan = Plan::new(&values, state, self.room);
        let scroll = state.scroll(&plan);
        let screen = scroll..scroll + self.room.height;
        let arrays: Vec<_> = (plan.blocks.iter())
            .filter_map(|block| Some((block, &block.array()?.key)))
            .collect();
        let selected = (arrays.iter()).position(|(_, key)| Some(*key) == state.selected.as_ref());
        let is_stuck = |block| plan.screen(state).is_stuck(block);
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
        // Into view, if it is not: all of it, or its start.
        let line = scroll
            .max(block.end().saturating_sub(self.room.height))
            .min(block.start);
        if line != scroll && !is_stuck(block) {
            self.keep_columns(None);
            self.wanted.state.scroll_to(&plan, line);
            self.is_scrolled = true;
        }
        self.wanted.state.selected = Some((*key).clone());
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
        let number = self.wanted.number;
        let half = |count: u64| (count / 2).max(1);
        if direction.is_vertical() {
            if !direction.is_forward() && self.begin_anew(&key) {
                self.wanted.state.selected = Some(key);
                return self.changed();
            }
            let Some((rows, place)) = self.wanted_rows(&key) else {
                return false;
            };
            let (first, by) = (rows.shown.start, half(rows.count()));
            let to = if direction.is_forward() {
                (first + by).min(rows.total - rows.count())
            } else {
                first.saturating_sub(by)
            };
            self.move_rows(&key, to, place, Mover::Step(now));
        } else if let Some((columns, _)) = self.wanted_columns(&key) {
            // Several presses before the next drawing are as far as they are one by one.
            let drawn = self.drawn.as_ref().and_then(|drawn| drawn.entry_of(&key));
            let count = drawn.map_or(columns.count(), |entry| entry.columns.count());
            self.step_columns(&key, direction.is_forward(), half(count));
        }
        if self.wanted.number == number {
            return false;
        }
        // A table tells it beside its name.
        if self.wanted_rows(&key).is_none() {
            self.told = Some((key.clone(), now));
        }
        self.wanted.state.selected = Some(key);
        self.changed()
    }

    /// The mouse, before anything else learns of it: a press anywhere ends what was done with the
    /// line. `at` is the cell, if it is known.
    pub(super) fn move_divider(
        &mut self,
        kind: PointerKind,
        at: Option<(u16, u16)>,
        now: Instant,
    ) -> Pointed {
        let Some(both) = self.drawn.as_ref().and_then(|drawn| drawn.both) else {
            return Pointed::default();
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
        let mut redraws = visible(self) != before;
        if is_taken {
            // Something that stood out does not any more.
            redraws |= self.drawn.as_ref().is_some_and(|it| self.lit(it).is_some());
            self.mouse.release();
            self.steady.release();
        }
        Pointed { is_taken, redraws }
    }

    /// Whether a window is over the variables from now on. When it opens, what was held stays where it
    /// is: nothing goes on by itself behind it.
    pub(super) fn set_covered(&mut self, is_covered: bool) {
        if is_covered && !self.is_covered {
            self.lose();
        }
        self.is_covered = is_covered;
    }

    /// Something else took the mouse. What was held stays where it is.
    pub(super) fn release_mouse(&mut self) {
        self.divider = Divider::default();
        self.mouse.release();
        self.steady.release();
    }

    /// The same if the button can still be down for what was held.
    fn lose_mouse(&mut self) {
        self.divider = Divider::default();
        self.mouse.lose();
        self.steady.release();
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
}

impl ValuesDrawn {
    /// The arrays with rows whose columns are known.
    fn tables(&self) -> impl Iterator<Item = (&VariableKey, &Entry)> {
        let tables = self.entries.iter().filter(|entry| entry.is_table());
        (tables.filter(|entry| !entry.columns.shown.is_empty())).filter_map(|entry| {
            match &entry.block {
                page::BlockKey::Variable(key) => Some((key, entry)),
                _ => None,
            }
        })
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

    pub(super) fn scroll(&self) -> usize {
        self.scroll
    }

    /// What is on the screen of this variable.
    pub(super) fn entry(&self, key: &VariableKey) -> Option<&Entry> {
        self.entry_of(key)
    }
}
