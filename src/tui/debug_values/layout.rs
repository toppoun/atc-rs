//! The lines that the variables become, and what of them is there. Nothing here knows the screen, a
//! session, or a key: the same values, state, and room always give the same lines.
//!
//! ```text
//! main
//!   n = 4    m = 5
//!
//!   a = {1, 2, 0, 2, 3}
//!
//!   dp                       rows 0–4 / 9   cols 2–5 / 8
//!   0 │ …  0      1    2      3  …
//!   1 │ … 10  10000   30     40  …
//!
//!   s = abc·····
//!
//!   pq = heap {9, 5, 8, 1}
//!
//! ▶ G  200 × 300
//! ```
//!
//! Everything takes only the room that the present values need: what stands below can move, but
//! there is no room without a use. Only the lines on the screen are made ([`page`]).
//!
//! What was read is a part of an array. Whether that is all that is visible of it is found with the
//! same measures as the lines ([`covers`]), so that nobody draws from what is not there.

use std::ops::Range;

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::page::{
    Block, BlockKey, Content, GAP, Height, INDENT, Plan, Room, Screen, Small, Start, State,
    UNSUPPORTED,
};
use super::steady::{Steady, Widths};
use super::{Wait, Waits};
use crate::debugger::{
    Function, HIDDEN, Index, Kind, Missing, Rows, Shown, Values, Variable, VariableKey, ViewSize,
};
use crate::tui::view::{clip_text_with_ellipsis, fit_styled_row};

/// Before the name of what is folded.
pub(super) const FOLDED: &str = "▶ ";
/// Before the name of an array that is open, while the mouse is there.
const OPEN: &str = "▼ ";
/// Always free at the right of the arrays, for the scrollbar of their rows and a gap before that of
/// the page. So the bars move nothing.
pub(super) const RIGHT: usize = 2;
/// Behind the name of a table: the two buttons with room to hit them. It is there also without them,
/// so that the bar does not move.
const BUTTONS: usize = 7;
/// How far behind the name they are.
const EXPAND: usize = 2;
const RESET: usize = 5;
/// The least room for the bar beside the name if the range is there, too.
const LEAST_BAR: usize = 10;
/// What stands for the elements that are not shown.
const MORE: &str = "…";
const RANGE_GAP: &str = "   ";
const LOADING: &str = "Loading…";
const LIMIT_EXCEEDED: &str = "(limit exceeded)";
/// Before the elements of a `priority_queue`, which are not in the order in which they come out.
const HEAP: &str = "heap ";

const GRAY: Style = Style::new().fg(Color::DarkGray);
const SELECTED: Style = Style::new().fg(Color::Cyan);

/// What the lines are made from.
#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub(super) values: &'a Values,
    pub(super) state: &'a State,
    pub(super) room: Room,
    /// How wide the columns are at least.
    pub(super) steady: &'a Steady,
    /// What is not there says so. Otherwise its place is empty: it comes in a moment.
    pub(super) is_late: bool,
    /// The same for what is not there of these variables, whatever `is_late` tells.
    pub(super) waits: &'a Waits,
    /// Nobody believes any more that it comes.
    pub(super) is_given_up: bool,
    /// What the mouse is at, or holds.
    pub(super) active: Option<Active<'a>>,
    /// An array with one dimension that tells for a moment what is shown of it.
    pub(super) told: Option<&'a VariableKey>,
}

/// Something with a name that stands out.
#[derive(Debug, Clone, Copy)]
pub(super) struct Active<'a> {
    pub(super) block: &'a BlockKey,
    pub(super) is_held: bool,
}

/// What is on the screen.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Page {
    pub(in crate::tui) lines: Vec<Line<'static>>,
    pub(in crate::tui) entries: Vec<Entry>,
    /// The first line of the page that is on the screen, and how many it has.
    pub(in crate::tui) scroll: usize,
    pub(in crate::tui) total: usize,
}

/// Something with a name on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Entry {
    pub(in crate::tui) block: BlockKey,
    /// The line with its name, and all of its lines without the empty one behind them, on the screen.
    pub(in crate::tui) head: Option<usize>,
    pub(in crate::tui) lines: Range<usize>,
    /// The columns before this one are its name, with what stands around it if it is folded.
    pub(in crate::tui) name_end: usize,
    pub(in crate::tui) is_array: bool,
    pub(in crate::tui) is_folded: bool,
    /// Without any for an array with one dimension, and for one that was not read.
    pub(in crate::tui) rows: Part,
    /// There are others that were not counted.
    pub(in crate::tui) has_more: bool,
    /// The elements of a row, or its characters. A row can end before others.
    pub(in crate::tui) columns: Part,
    /// They are bits, and the last one is the bit 0.
    pub(in crate::tui) is_bits: bool,
    /// Where it is moved to the side: the values of an array with one dimension, or what is beside
    /// the name of another one. Without any if nothing is there.
    pub(in crate::tui) bar: Range<usize>,
    /// The range of the rows and columns has a place of its own behind the bar.
    pub(in crate::tui) has_range: bool,
    /// Those of the lines that have a row each.
    pub(in crate::tui) rail: Range<usize>,
    /// The empty line below the rows, if the mouse can move it, and how many rows are on the page.
    pub(in crate::tui) edge: Option<usize>,
    pub(in crate::tui) height: u64,
    /// The buttons for all rows, and for as many as in the beginning.
    pub(in crate::tui) expand: Option<usize>,
    pub(in crate::tui) reset: Option<usize>,
    pub(in crate::tui) widths: Widths,
}

impl Entry {
    /// An open array with elements, which can be moved.
    pub(super) fn is_open(&self) -> bool {
        self.is_array && !self.is_folded && (self.columns.total > 0 || self.is_table())
    }

    pub(super) fn is_table(&self) -> bool {
        self.rows.total > 0
    }
}

/// Which elements of an array are visible, in one direction.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Part {
    pub(in crate::tui) shown: Range<u64>,
    pub(in crate::tui) total: u64,
}

impl Part {
    pub(super) fn count(&self) -> u64 {
        self.shown.end - self.shown.start
    }

    pub(super) fn is_whole(&self) -> bool {
        self.shown.end - self.shown.start >= self.total
    }

    /// `3–12 / 1000`, counted from 0. `more` tells that there are others which were not counted.
    pub(in crate::tui) fn range(&self, more: bool) -> String {
        let Range { start, end } = self.shown;
        let more = if more { "+" } else { "" };
        format!("{start}–{} / {}{more}", end.max(start + 1) - 1, self.total)
    }

    /// `bits 58–0 / 1000`: the numbers of the first and of the last one that is visible, from the
    /// left.
    fn bits(&self) -> String {
        let Range { start, end } = self.shown;
        let (first, last) = (self.total - 1 - start, self.total - end.max(start + 1));
        format!("bits {first}–{last} / {}", self.total)
    }
}

#[cfg(test)]
thread_local! {
    /// How often the lines were made.
    pub(in crate::tui) static PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The lines on the screen, from the first one on.
pub(super) fn page(input: Input<'_>) -> Page {
    #[cfg(test)]
    PAGES.set(PAGES.get() + 1);
    let plan = Plan::new(input.values, input.state, input.room);
    let screen = plan.screen(input.state);
    let scroll = screen.lines.start;
    let mut page = Page {
        lines: vec![Line::default(); input.room.height.min(plan.lines.saturating_sub(scroll))],
        entries: Vec::new(),
        scroll,
        total: plan.lines,
    };
    for block in plan.blocks.iter().filter(|block| screen.has(block)) {
        Drawing {
            input,
            screen: &screen,
            block,
            page: &mut page,
        }
        .draw();
    }
    page
}

/// What would be on the screen, as far as it is not there.
#[derive(Debug, Default)]
pub(super) struct Gaps {
    /// The variables of which something is coming.
    pub(super) coming: Vec<VariableKey>,
    /// Those of which something was not asked for.
    pub(super) unread: Vec<VariableKey>,
    /// Something was folded when it was read, or open.
    was_folded: bool,
}

impl Gaps {
    /// Whether everything was asked for. The answer says itself what of that is coming.
    pub(super) fn is_read(&self) -> bool {
        self.unread.is_empty() && !self.was_folded
    }
}

pub(super) fn gaps(values: &Values, state: &State, room: Room, steady: &Steady) -> Gaps {
    let mut gaps = Gaps::default();
    if room.width == 0 {
        return gaps;
    }
    let plan = Plan::new(values, state, room);
    let screen = plan.screen(state);
    for block in plan.blocks.iter().filter(|block| screen.has(block)) {
        match &block.content {
            Content::Title(function) => {
                gaps.was_folded |= !block.is_folded && function.folded.is_some();
            }
            Content::Short(_, variables, lines) => {
                let lines = (lines.iter().enumerate())
                    .filter(|(line, _)| screen.lines.contains(&(block.start + line)));
                let visible = lines.flat_map(|(_, line)| &variables[line.clone()]);
                (gaps.coming).extend(visible.filter_map(|small| small.coming.cloned()));
            }
            Content::Variable(variable) if block.is_folded => {
                gaps.was_folded |= matches!(size(&variable.value), Some(Size::Rough(_)));
            }
            Content::Variable(variable) => {
                if let Some(it) = measure(block, variable, state, room, &screen, steady) {
                    let key = || variable.key.clone();
                    gaps.coming.extend(it.is_coming.then(key));
                    gaps.unread.extend((!it.is_there).then(key));
                }
            }
            Content::TooDeep | Content::Unsupported(..) => {}
        }
    }
    gaps
}

/// Whether everything that would be on the screen is there.
#[cfg(test)]
pub(super) fn covers(values: &Values, state: &State, room: Room, steady: &Steady) -> bool {
    let gaps = gaps(values, state, room, steady);
    gaps.is_read() && gaps.coming.is_empty()
}

/// An open array on the screen.
pub(super) struct Measured {
    /// The rows on the screen.
    pub(super) seen: Range<u64>,
    /// Those that decide how wide the columns are.
    pub(super) deciding: Range<u64>,
    pub(super) columns: Part,
    /// The first column that was read, and how wide each of those is.
    first: u64,
    widths: Vec<usize>,
    /// How wide the indices are, one for each dimension.
    indices: Vec<usize>,
    /// All that is visible of it was asked for.
    pub(super) is_there: bool,
    /// All columns that are visible were read, whatever the rows are.
    pub(super) has_columns: bool,
    /// Something of it that is visible is coming.
    pub(super) is_coming: bool,
}

/// `None` for what is no array, or was not read as one.
pub(super) fn measure(
    block: &Block<'_>,
    variable: &Variable,
    state: &State,
    room: Room,
    screen: &Screen,
    steady: &Steady,
) -> Option<Measured> {
    let marks = variable.marks;
    let start = |length: u64| {
        let array = state.array(&variable.key);
        array.start(length, room.width, marks.is_bits)
    };
    // An array with one dimension, which stands beside its name.
    let line = |first: u64, length: u64, widths: Vec<usize>, form: Form| {
        let strip = Strip {
            first,
            length,
            widths: &widths,
            form,
        };
        let heap = if marks.is_heap { HEAP.width() } else { 0 };
        let used = INDENT + name_of(variable, room.width).width() + 3 + heap;
        let room = room.width.saturating_sub(used + RIGHT);
        let (columns, has_columns) = strip.shown(start(length), room);
        Some(Measured {
            seen: 0..0,
            deciding: 0..0,
            columns,
            first,
            widths,
            indices: Vec::new(),
            is_there: has_columns,
            has_columns,
            is_coming: false,
        })
    };
    // Nothing is known but where it stands.
    let unknown = |is_coming: bool| Measured {
        seen: if is_coming { screen.rows(block) } else { 0..0 },
        deciding: 0..0,
        columns: Part::default(),
        first: 0,
        widths: Vec::new(),
        indices: Vec::new(),
        is_there: is_coming,
        has_columns: false,
        is_coming,
    };
    let table = Table {
        block,
        room,
        seen: screen.rows(block),
        least: steady.widths(&variable.key),
        is_held: steady.held.as_ref() == Some(&variable.key),
        has_keys: marks.has_keys,
    };
    match &variable.value {
        Shown::Row {
            length,
            first,
            cells,
            missing,
            ..
        } => {
            let widths = cells.iter().map(|cell| cell.width()).collect();
            line(*first, *length, widths, Form::ROW).map(|measured| Measured {
                is_there: measured.is_there || missing.is_some(),
                is_coming: *missing == Some(Missing::Coming),
                ..measured
            })
        }
        Shown::Line {
            length,
            first,
            text,
        } => line(*first, *length, vec![1; text.chars().count()], Form::BOARD),
        Shown::Table { kind, array } if array.total > 0 => {
            Some(table.measure(array, Form::of(*kind), start(array.longest)))
        }
        Shown::Board(array) if array.total > 0 => {
            Some(table.measure(array, Form::BOARD, start(array.longest)))
        }
        // It was folded when it was read.
        Shown::Folded(_) => Some(unknown(false)),
        Shown::Coming(_) => Some(unknown(true)),
        _ => None,
    }
}

/// The rows of an array on the screen.
struct Table<'a> {
    block: &'a Block<'a>,
    room: Room,
    seen: Range<u64>,
    /// How wide the columns are at least.
    least: Option<&'a Widths>,
    /// The mouse moves its lower edge.
    is_held: bool,
    /// Keys stand before the rows, and not their numbers.
    has_keys: bool,
}

impl Table<'_> {
    fn measure<T: Cells>(self, array: &Rows<T>, form: Form, start: Start) -> Measured {
        let Self {
            block,
            room,
            seen,
            has_keys,
            ..
        } = self;
        // Rows that come and go at the edge of the screen move nothing to the side: as long as all
        // rows of the array fit on the screen, all of them count.
        let count = (block.rows.end - block.rows.start) as usize;
        let deciding = if count <= room.height {
            block.rows.clone()
        } else {
            seen.clone()
        };
        let read = array.first..array.first + array.rows.len() as u64;
        let has_rows =
            deciding.is_empty() || read.start <= deciding.start && deciding.end <= read.end;
        // While the lower edge moves, all rows that can come to the screen by that count, as far as
        // they are there.
        let end = if self.is_held {
            deciding.end.max(seen.start + room.height as u64)
        } else {
            deciding.end
        };
        let known = deciding.start.max(read.start)..end.min(read.end);
        let rows = if known.is_empty() {
            &array.rows[..0]
        } else {
            &array.rows[(known.start - read.start) as usize..(known.end - read.start) as usize]
        };

        let mut widths = vec![1; array.columns as usize];
        let depth = array.rows[0].indices.len();
        let mut indices = vec![1; depth];
        if depth == 1 && !has_keys {
            // Wide enough for every row, so that nothing moves when others come.
            indices[0] = digits(array.total - 1);
        }
        for row in rows {
            for (width, index) in indices.iter_mut().zip(&row.indices) {
                *width = index_width(index).max(*width);
            }
            if let Some(content) = &row.content {
                content.cells.widen(&mut widths);
            }
        }
        if let Some(least) = self.least {
            for (width, least) in indices.iter_mut().zip(&least.indices) {
                *width = (*least).max(*width);
            }
            let read = array.column..array.column + array.columns;
            for (column, least) in least.columns.range(read) {
                let width = &mut widths[(column - array.column) as usize];
                *width = (*least).max(*width);
            }
        }
        let strip = Strip {
            first: array.column,
            length: array.longest,
            widths: &widths,
            form,
        };
        // GDB says why these are not there, so nobody asked for too little.
        let (mut is_coming, mut is_all_missing) = (false, true);
        for (_, row) in (array.first..)
            .zip(&array.rows)
            .filter(|(at, _)| seen.contains(at))
        {
            is_coming |= row.missing == Some(Missing::Coming);
            is_all_missing &= row.missing.is_some();
        }
        let gutter = gutter(&indices);
        let (columns, has_columns) = strip.shown(start, room.width.saturating_sub(gutter + RIGHT));
        Measured {
            seen,
            deciding,
            columns,
            first: array.column,
            widths,
            indices,
            is_there: has_rows && (has_columns || is_all_missing),
            has_columns,
            is_coming,
        }
    }
}

fn index_width(index: &Index) -> usize {
    match index {
        Index::Number(index) => digits(*index),
        Index::Key(text) => text.width(),
        Index::Nothing(()) => 0,
    }
}

/// How wide everything before the first element of a row is.
fn gutter(indices: &[usize]) -> usize {
    INDENT + indices.iter().sum::<usize>() + indices.len() - 1 + 3
}

/// `rows 3–7 / 1000   cols 0–9 / 1000`, without what is visible as a whole. `is_bits` tells what the
/// columns are, and `more` that not all rows were counted.
pub(super) fn range(rows: &Part, columns: &Part, is_bits: bool, more: bool) -> String {
    let mut ranges = Vec::new();
    if !rows.shown.is_empty() && (more || !rows.is_whole()) {
        ranges.push(format!("rows {}", rows.range(more)));
    }
    if !columns.is_whole() && !columns.shown.is_empty() {
        ranges.push(if is_bits {
            columns.bits()
        } else {
            format!("cols {}", columns.range(false))
        });
    }
    ranges.join(RANGE_GAP)
}

/// The name of a variable that has a line of its own.
fn name_of(variable: &Variable, width: usize) -> String {
    clip_text_with_ellipsis(&variable.name, (width / 2).max(1))
}

/// How many elements a folded array has.
enum Size {
    Exact(String),
    /// The numbers of what was read while it was open do not tell all of it.
    Rough(String),
}

fn size(value: &Shown) -> Option<Size> {
    fn of_rows<T>(array: &Rows<T>) -> Size {
        let total = array.total;
        if total == 0 {
            return Size::Exact("0".into());
        }
        if array.rows[0].indices.len() > 1 {
            return Size::Rough(MORE.into());
        }
        let mut lengths = (array.rows.iter()).map(|row| row.content.as_ref().map(|it| it.length));
        let first = lengths.next().flatten();
        match first {
            Some(first) if lengths.all(|length| length == Some(first)) => {
                let is_all = array.rows.len() as u64 == total;
                let text = format!("{total} × {first}");
                if is_all {
                    Size::Exact(text)
                } else {
                    Size::Rough(text)
                }
            }
            _ => Size::Exact(format!("{total} × {MORE}")),
        }
    }
    match value {
        Shown::Row { length, .. } | Shown::Line { length, .. } => {
            Some(Size::Exact(length.to_string()))
        }
        Shown::Table { array, .. } => Some(of_rows(array)),
        Shown::Board(array) => Some(of_rows(array)),
        Shown::Folded(lengths) => {
            let lengths = (lengths.iter())
                .map(|length| length.map_or_else(|| MORE.to_owned(), |length| length.to_string()));
            Some(Size::Exact(lengths.collect::<Vec<_>>().join(" × ")))
        }
        _ => None,
    }
}

/// One block that is on the screen.
struct Drawing<'a, 'p> {
    input: Input<'a>,
    screen: &'a Screen,
    block: &'a Block<'a>,
    page: &'p mut Page,
}

impl<'a> Drawing<'a, '_> {
    /// `line` is counted from the first one of the block. A line never is wider than the room.
    fn put(&mut self, line: usize, spans: Vec<Span<'static>>) {
        let first = self.screen.lines.start;
        // The name of an array is on the first line of the screen while its rows are there.
        let line = if line == 0 && self.screen.is_stuck(self.block) {
            first
        } else {
            self.block.start + line
        };
        if !self.screen.lines.contains(&line) {
            return;
        }
        let width = self.input.room.width;
        let spans = Line::from(spans);
        self.page.lines[line - first] = if spans.width() > width {
            fit_styled_row(spans.spans, width)
        } else {
            spans
        };
    }

    fn put_indented(&mut self, line: usize, text: String, style: Style) {
        self.put(line, vec![Span::raw(indent()), Span::styled(text, style)]);
    }

    fn draw(mut self) {
        let block = self.block;
        match &block.content {
            Content::TooDeep => {
                self.put(0, vec![Span::raw("main")]);
                self.put_indented(1, "(unreadable: too deep)".into(), GRAY);
            }
            Content::Title(function) => self.title(function),
            Content::Short(_, variables, lines) => {
                let room = self.input.room.width.saturating_sub(INDENT);
                for (index, line) in lines.iter().enumerate() {
                    let mut spans = vec![Span::raw(indent())];
                    for small in &variables[line.clone()] {
                        if spans.len() > 1 {
                            spans.push(Span::raw(" ".repeat(GAP)));
                        }
                        self.small(&mut spans, small, room);
                    }
                    self.put(index, spans);
                }
            }
            Content::Variable(variable) => self.variable(variable),
            Content::Unsupported(_, names, lines) => {
                for (index, line) in lines.iter().enumerate() {
                    let mut text = names[line.clone()].join(", ");
                    text.push_str(if index + 1 == lines.len() {
                        UNSUPPORTED
                    } else {
                        ","
                    });
                    self.put_indented(index, text, GRAY);
                }
            }
        }
    }

    fn entry(&mut self, name_end: usize) {
        let Self { block, screen, .. } = &*self;
        let lines = &screen.lines;
        let on = |line: usize| line.clamp(lines.start, lines.end) - lines.start;
        let is_visible = lines.contains(&block.start) || screen.is_stuck(block);
        self.page.entries.push(Entry {
            block: block.key(),
            head: is_visible.then(|| on(block.start)),
            lines: on(block.start)..on(block.end() - usize::from(!block.rows.is_empty())),
            name_end,
            is_array: block.array().is_some(),
            is_folded: block.is_folded,
            rows: Part::default(),
            has_more: false,
            columns: Part::default(),
            is_bits: block.array().is_some_and(|array| array.marks.is_bits),
            bar: 0..0,
            has_range: false,
            rail: 0..0,
            edge: None,
            height: 0,
            expand: None,
            reset: None,
            widths: Widths::default(),
        });
    }

    /// The mouse is at this, or holds it.
    fn active(&self) -> Option<Active<'a>> {
        let active = self.input.active;
        active.filter(|active| *active.block == self.block.key())
    }

    fn title(&mut self, function: &Function) {
        let style = if self.active().is_some() {
            SELECTED
        } else {
            Style::new()
        };
        let mut spans = vec![Span::styled(title(function), style)];
        if self.block.is_folded {
            let count = function.folded.unwrap_or(function.variables.len() as u64);
            let noun = if count == 1 { "variable" } else { "variables" };
            spans.insert(0, Span::styled(FOLDED, GRAY));
            spans.push(Span::styled(format!("  {count} {noun}"), GRAY));
        } else if self.block.lines > 1
            && let Some(reason) = self.gap(None, None)
        {
            self.put_indented(1, reason.into(), GRAY);
        }
        let name_end = spans.iter().map(Span::width).sum();
        self.put(0, spans);
        self.entry(name_end);
    }

    /// What stands in the place of something that is not there, for this reason if GDB told one. Nothing
    /// as long as it can come in a moment.
    fn gap(&self, key: Option<&VariableKey>, missing: Option<Missing>) -> Option<&'static str> {
        let Input {
            is_late,
            is_given_up,
            waits,
            ..
        } = self.input;
        if missing == Some(Missing::LimitExceeded) || is_given_up {
            return Some(LIMIT_EXCEEDED);
        }
        let has_waited = |key| waits.get(key).is_some_and(|wait: &Wait| wait.is_told);
        (is_late || key.is_some_and(has_waited)).then_some(LOADING)
    }

    /// A variable beside others: `n = 4`, in at most `room` columns. While it is coming nothing beside
    /// it moves.
    fn small(&self, spans: &mut Vec<Span<'static>>, small: &Small<'_>, room: usize) {
        let text = clip_text_with_ellipsis(&format!("{} = {}", small.name, small.text), room);
        let gap = (small.coming).and_then(|key| self.gap(Some(key), Some(Missing::Coming)));
        let Some(gap) = gap else {
            spans.push(Span::raw(text));
            return;
        };
        let name = clip_text_with_ellipsis(&format!("{} = ", small.name), room);
        let width = text.width().saturating_sub(name.width());
        let gap = clip_text_with_ellipsis(gap, width);
        spans.push(Span::raw(name));
        spans.push(Span::styled(format!("{gap:<width$}"), GRAY));
    }

    /// A variable with lines of its own.
    fn variable(&mut self, variable: &Variable) {
        let is_selected = self.input.state.selected.as_ref() == Some(&variable.key);
        let active = self.active().filter(|_| self.block.array().is_some());
        let style = if is_selected || active.is_some() {
            SELECTED
        } else {
            Style::new()
        };
        let name = name_of(variable, self.input.room.width);
        let mut head = vec![Span::raw(indent()), Span::styled(name, style)];
        let mut name_end = head.iter().map(Span::width).sum();
        if self.block.is_folded {
            head[0] = Span::styled(FOLDED, GRAY);
            let size = match size(&variable.value) {
                Some(Size::Exact(text) | Size::Rough(text)) => format!("  {text}"),
                None => reason(&variable.value).unwrap_or_default().into(),
            };
            head.push(Span::styled(size, GRAY));
            name_end = head.iter().map(Span::width).sum();
            self.put(0, head);
            self.entry(name_end);
            return;
        }
        if active.is_some() {
            head[0] = Span::styled(OPEN, GRAY);
        }
        let Input {
            state,
            room,
            steady,
            ..
        } = self.input;
        let measured = measure(self.block, variable, state, room, self.screen, steady);
        if variable.marks.is_heap && !self.block.rows.is_empty() {
            // It belongs to the name, so that no bar and no button is over it.
            head.push(Span::styled(format!(" {}", HEAP.trim_end()), GRAY));
            name_end = head.iter().map(Span::width).sum();
        }
        self.entry(name_end);
        match (&variable.value, measured) {
            (Shown::One { text, .. }, _) => {
                head.push(Span::raw(format!(" = {text}")));
                self.put(0, head);
            }
            (Shown::Row { cells, missing, .. }, Some(measured)) => {
                self.row(head, variable, &measured, *missing, |head| {
                    let columns = &measured.columns;
                    head.push(Span::raw("{"));
                    if columns.shown.start > 0 {
                        head.push(Span::styled(MORE, GRAY));
                        head.push(Span::raw(", "));
                    }
                    head.push(Span::raw(cells[measured.shown()].join(", ")));
                    if columns.shown.end < columns.total {
                        head.push(Span::raw(", "));
                        head.push(Span::styled(MORE, GRAY));
                    }
                    head.push(Span::raw("}"));
                });
            }
            (Shown::Line { length: 0, .. }, _) => {
                head.push(Span::raw(" = {}"));
                self.put(0, head);
            }
            (Shown::Line { text, .. }, Some(measured)) => {
                self.row(head, variable, &measured, None, |head| {
                    let Measured {
                        columns, widths, ..
                    } = &measured;
                    let cells = &text.texts()[measured.shown()];
                    Form::BOARD.write(
                        head,
                        cells.iter().zip(widths),
                        &columns.shown,
                        columns.total,
                    );
                });
            }
            (Shown::Table { kind, array }, Some(measured)) => {
                self.table(head, is_selected, array, Form::of(*kind), &measured);
            }
            (Shown::Board(array), Some(measured)) => {
                self.table(head, is_selected, array, Form::BOARD, &measured);
            }
            (Shown::Table { .. } | Shown::Board(_), None) => {
                head.push(Span::raw(" = "));
                if variable.marks.is_heap {
                    head.push(Span::styled(HEAP, GRAY));
                }
                head.push(Span::raw("{}"));
                self.put(0, head);
            }
            (value, _) => {
                let missing = matches!(value, Shown::Coming(_)).then_some(Missing::Coming);
                if let Some(reason) = reason(value) {
                    head.push(Span::styled(reason, GRAY));
                } else if let Some(reason) = self.gap(Some(&variable.key), missing) {
                    head.push(Span::styled(format!("  {reason}"), GRAY));
                }
                self.put(0, head);
            }
        }
    }

    /// The one of the array that is drawn now.
    fn last(&mut self) -> &mut Entry {
        let last = self.page.entries.len() - 1;
        &mut self.page.entries[last]
    }

    /// `a = {…, 37, 38, …}`. What is behind the ` = ` comes from `write`, unless it is `missing`.
    fn row(
        &mut self,
        mut head: Vec<Span<'static>>,
        variable: &Variable,
        measured: &Measured,
        missing: Option<Missing>,
        write: impl FnOnce(&mut Vec<Span<'static>>),
    ) {
        let columns = &measured.columns;
        let marks = variable.marks;
        head.push(Span::raw(" = "));
        let edge = self.input.room.width.saturating_sub(RIGHT);
        let heap = if marks.is_heap { HEAP.width() } else { 0 };
        let entry = self.last();
        entry.columns = columns.clone();
        entry.bar = (entry.name_end + 3 + heap).min(edge)..edge;
        if columns.shown.is_empty() && columns.total > 0 {
            if let Some(reason) = self.gap(Some(&variable.key), missing) {
                head.push(Span::styled(reason, GRAY));
            }
            self.put(0, head);
            return;
        }
        if marks.is_heap {
            head.push(Span::styled(HEAP, GRAY));
        }
        let before = head.len();
        write(&mut head);
        let active = self.active();
        let is_told = self.input.told == Some(&variable.key);
        if (is_told || active.is_some()) && !columns.is_whole() {
            let is_held = active.is_some_and(|active| active.is_held);
            let style = if is_told || is_held { SELECTED } else { GRAY };
            if marks.is_bits {
                let digits = head.split_off(before);
                head.extend(over_first(digits, columns, style));
            } else {
                // Over the last elements for that time, so that none of them moves.
                let range = format!("  {}", columns.range(false));
                let line = fit_styled_row(head, edge.saturating_sub(range.width()));
                head = line.spans;
                head.push(Span::styled(range, style));
            }
        }
        self.put(0, head);
    }

    /// The name, and one line for each row below it.
    fn table<T: Cells>(
        &mut self,
        head: Vec<Span<'static>>,
        is_selected: bool,
        array: &Rows<T>,
        form: Form,
        measured: &Measured,
    ) {
        let Measured { seen, columns, .. } = measured;
        let rows = Part {
            shown: seen.clone(),
            total: array.total,
        };
        self.places(array, measured, &rows);
        // While the bar needs that place, the range is over it only as long as the mouse holds it.
        let is_active = self.active().is_some();
        let (has_range, is_bits) = (self.last().has_range, self.last().is_bits);
        let is_stuck = self.screen.is_stuck(self.block);
        let tells = is_selected || is_stuck || is_active;
        let range = if tells && (has_range || !is_active) {
            range(&rows, columns, is_bits, !array.is_whole)
        } else {
            String::new()
        };
        self.put_with_range(head, range);

        let block = self.block;
        let (key, has_keys) = (block.array()).map_or((None, false), |array| {
            (Some(&array.key), array.marks.has_keys)
        });
        for row in seen.clone() {
            let line = 1 + (row - block.rows.start) as usize;
            let is_up = row == block.rows.start && row > 0;
            let is_down = row + 1 == block.rows.end && (row + 1 < array.total || !array.is_whole);
            let edge = match (is_up, is_down) {
                (false, false) => "│",
                (true, false) => "↑",
                (false, true) => "↓",
                (true, true) => "↕",
            };
            let read = (row.checked_sub(array.first))
                .and_then(|at| array.rows.get(usize::try_from(at).ok()?));
            let indices = match read {
                Some(read) => read.indices.clone(),
                None if measured.indices.len() == 1 && !has_keys => vec![Index::Number(row)],
                // Nobody knows them before they are read.
                None => Vec::new(),
            };
            let mut texts = vec![String::new(); measured.indices.len()];
            for (text, index) in texts.iter_mut().zip(indices) {
                *text = index.to_string();
            }
            let texts = (texts.iter().zip(&measured.indices))
                .map(|(text, width)| " ".repeat(width.saturating_sub(text.width())) + text)
                .collect::<Vec<_>>();
            let mut spans = vec![
                Span::raw(indent()),
                Span::styled(format!("{} {edge} ", texts.join(" ")), GRAY),
            ];
            let missing = read.and_then(|read| read.missing);
            let content = read.map(|read| read.content.as_ref());
            match content {
                Some(None) if missing.is_none() => {
                    spans.push(Span::styled("(unreadable)", GRAY));
                }
                Some(Some(content)) if content.length == 0 => {
                    // It is empty itself, and does not only end before the visible part.
                    spans.push(Span::styled("{}", GRAY));
                }
                Some(Some(content)) if !columns.shown.is_empty() => {
                    let cells = content.cells.texts();
                    let part = measured.shown();
                    let part = part.start.min(cells.len())..part.end.min(cells.len());
                    let widths = &measured.widths[measured.shown()];
                    let cells = cells[part].iter().zip(widths);
                    form.write(&mut spans, cells, &columns.shown, content.length);
                }
                _ => {
                    let reason = self.gap(key, missing);
                    spans.extend(reason.map(|reason| Span::styled(reason, GRAY)));
                }
            }
            self.put(line, spans);
        }
    }

    /// Where the bars and the buttons are, whether they are visible or not.
    fn places<T>(&mut self, array: &Rows<T>, measured: &Measured, rows: &Part) {
        let Self { block, screen, .. } = &*self;
        let array_state = match block.array() {
            Some(variable) => self.input.state.array(&variable.key),
            None => return,
        };
        let lines = &screen.lines;
        let on = |line: usize| line.clamp(lines.start, lines.end) - lines.start;
        let first_row = block.start + 1 + (rows.shown.start - block.rows.start) as usize;
        let rail = on(first_row)..on(first_row + rows.count() as usize);
        let first_height = Height::First.of(array.total);
        let height = block.rows.end - block.rows.start;
        let can_change = array.total > first_height || height < array.total;
        let below = block.end() - 1;
        let edge = (can_change && lines.contains(&below)).then(|| on(below));
        let is_set = matches!(array_state.height, Height::Set(_)) && array.total > first_height;
        let right = self.input.room.width.saturating_sub(RIGHT);
        let columns = measured.columns.clone();

        // As much as the range takes at most, so that the bar is as long at every place.
        let widest = |total: u64| 2 * digits(total.saturating_sub(1)) + 4 + digits(total);
        let widest = 13 + widest(array.total) + widest(columns.total);
        let mut widths = Widths {
            indices: measured.indices.clone(),
            ..Widths::default()
        };
        if !columns.shown.is_empty() {
            let shown = (columns.shown.clone()).zip(&measured.widths[measured.shown()]);
            widths.columns = shown.map(|(column, width)| (column, *width)).collect();
        }

        let entry = self.last();
        let from = (entry.name_end + 1 + BUTTONS).min(right);
        entry.has_range = right >= from + LEAST_BAR + 2 + widest;
        entry.bar = if columns.is_whole() {
            0..0
        } else if entry.has_range {
            from..right - widest - 2
        } else {
            from..right
        };
        let name_end = entry.name_end;
        let button =
            |at: usize, is_there: bool| Some(name_end + at).filter(|at| is_there && at + 1 < right);
        entry.expand = button(EXPAND, height < array.total || is_set);
        entry.reset = button(RESET, height != first_height);
        (entry.rail, entry.edge, entry.height) = (rail, edge, height);
        (entry.rows, entry.columns, entry.widths) = (rows.clone(), columns, widths);
        entry.has_more = !array.is_whole;
    }

    /// `head`, and at the right edge what part of the array is visible.
    fn put_with_range(&mut self, mut head: Vec<Span<'static>>, range: String) {
        let used: usize = head.iter().map(Span::width).sum();
        let edge = self.input.room.width.saturating_sub(RIGHT);
        if let Some(gap) = edge.checked_sub(used + range.width())
            && gap >= 2
            && !range.is_empty()
        {
            head.push(Span::raw(" ".repeat(gap)));
            head.push(Span::styled(range, GRAY));
        }
        self.put(0, head);
    }
}

impl Measured {
    /// Where the visible columns are in what was read.
    fn shown(&self) -> Range<usize> {
        let Range { start, end } = self.columns.shown;
        (start - self.first) as usize..(end - self.first) as usize
    }
}

/// The `digits` of a bitset with the range of the visible ones over the first of them: the last ones
/// are those that count, and none of them moves. Without a range if no digit would be left.
fn over_first(digits: Vec<Span<'static>>, columns: &Part, style: Style) -> Vec<Span<'static>> {
    let range = format!("{} ", columns.bits());
    // There is always something before those that are left.
    let hidden = range.width() + 1;
    let has_after = columns.shown.end < columns.total;
    let width: usize = digits.iter().map(Span::width).sum();
    if width <= hidden + usize::from(has_after) {
        return digits;
    }
    let mut spans = vec![Span::styled(range, style), Span::styled(MORE, GRAY)];
    let mut left = hidden;
    for span in digits {
        // Each character has one column.
        let count = span.content.chars().count();
        let rest: String = span.content.chars().skip(left).collect();
        left = left.saturating_sub(count);
        if !rest.is_empty() {
            spans.push(Span::styled(rest, span.style));
        }
    }
    spans
}

fn indent() -> &'static str {
    "  "
}

/// Why an array is not there.
fn reason(value: &Shown) -> Option<&'static str> {
    match value {
        Shown::Unreadable => Some(" (unreadable)"),
        Shown::LimitExceeded => Some(" (limit exceeded)"),
        _ => None,
    }
}

/// How the elements of a row stand side by side.
#[derive(Debug, Clone, Copy)]
struct Form {
    /// Between two elements.
    gap: usize,
    /// For what stands before the first element while there are others before it, and behind the last
    /// one.
    before: usize,
    after: usize,
    /// Always there.
    around: usize,
    is_right_aligned: bool,
}

impl Form {
    fn of(kind: Kind) -> Self {
        match kind {
            Kind::Number | Kind::Bool => Self::NUMBERS,
            Kind::Character | Kind::Text | Kind::Pair => Self::TEXTS,
        }
    }

    /// `{…, 1, 2, …}`
    const ROW: Self = Self {
        gap: 2,
        before: 3,
        after: 3,
        around: 2,
        is_right_aligned: false,
    };
    /// `… 1  2  …`
    const NUMBERS: Self = Self {
        gap: 2,
        before: 2,
        after: 3,
        around: 0,
        is_right_aligned: true,
    };
    const TEXTS: Self = Self {
        is_right_aligned: false,
        ..Self::NUMBERS
    };
    /// `….#.…`
    const BOARD: Self = Self {
        gap: 0,
        before: 1,
        after: 1,
        around: 0,
        is_right_aligned: false,
    };

    /// Adds the visible part of a row of a table: its `cells` with their widths. A row that ends
    /// before that part has only the sign that there is something.
    fn write<'a>(
        self,
        line: &mut Vec<Span<'static>>,
        cells: impl Iterator<Item = (&'a &'a str, &'a usize)>,
        columns: &Range<u64>,
        length: u64,
    ) {
        if columns.start > 0 {
            line.push(Span::styled(format!("{MORE:<0$}", self.before), GRAY));
        }
        let mut text = String::new();
        for (index, (cell, &width)) in cells.enumerate() {
            if index > 0 {
                text.push_str(&" ".repeat(self.gap));
            }
            let blank = " ".repeat(width.saturating_sub(cell.width()));
            if self.gap == 0 && cell.starts_with(HIDDEN) {
                // It stands for a character that is not this one.
                line.push(Span::raw(std::mem::take(&mut text)));
                line.push(Span::styled((*cell).to_owned(), GRAY));
            } else if self.is_right_aligned {
                text.push_str(&blank);
                text.push_str(cell);
            } else {
                text.push_str(cell);
                text.push_str(&blank);
            }
        }
        line.push(Span::raw(text));
        if columns.end < length {
            line.push(Span::styled(format!("{MORE:>0$}", self.after), GRAY));
        }
    }
}

/// The elements that were read of a row, or of all rows of a table.
struct Strip<'a> {
    /// The index of the first one of them.
    first: u64,
    /// How many there are, or in the longest row.
    length: u64,
    widths: &'a [usize],
    form: Form,
}

impl Strip<'_> {
    /// Which elements are visible in `room` columns, as `start` tells. If the user wants to see more
    /// than what is left, the last one is at the end. At least one is visible, if any was read.
    ///
    /// Also whether that is all: with what was not read there would not be more of them, and no
    /// others.
    fn shown(&self, start: Start, room: usize) -> (Part, bool) {
        let part = |shown: Range<u64>| Part {
            shown,
            total: self.length,
        };
        if self.length == 0 {
            return (part(0..0), true);
        }
        let count = self.widths.len();
        let end = self.first + count as u64;
        let known = match start {
            Start::From(first) | Start::Kept(first) => first.min(self.length - 1),
            Start::Until(end) => end.clamp(1, self.length) - 1,
        };
        if !(self.first..end).contains(&known) {
            return (part(known..known), false);
        }
        let mut sums = vec![0];
        sums.extend(self.widths.iter().scan(0, |sum, width| {
            *sum += width;
            Some(*sum)
        }));
        let has_before = |start: usize| self.first + start as u64 > 0;
        let has_after = |end: usize| self.first + (end as u64) < self.length;
        let needed = |start: usize, end: usize, before: bool, after: bool| {
            sums[end] - sums[start]
                + self.form.gap * (end - start - 1)
                + self.form.around
                + if before { self.form.before } else { 0 }
                + if after { self.form.after } else { 0 }
        };
        let fits = |start, end| needed(start, end, has_before(start), has_after(end)) <= room;
        // What has to be visible up to here lets others in before it, as far as it still fits.
        let end = match start {
            Start::Until(end) if end < self.length => Some((end.max(1) - self.first) as usize),
            Start::From(_) | Start::Until(_) if !has_after(count) => Some(count),
            _ => None,
        };
        let mut start = (known - self.first) as usize;
        if let Some(end) = end {
            while start > 0 && fits(start - 1, end) {
                start -= 1;
            }
        }
        let last = (start + 1..=count).rev().find(|&end| fits(start, end));
        let last = last.unwrap_or(start + 1);
        // One more takes this at least.
        let least = self.form.gap + 1;
        // There are never more of them, however wide the screen is.
        let is_most = start == 0 && self.form.gap > 0 && count >= ViewSize::MAX_COLUMNS.into();
        let has_start = end.is_none_or(|end| {
            start > 0
                || !has_before(0)
                || needed(0, end, false, has_after(end)) + least > room
                || is_most
        });
        // It can be the last one, and then nothing is said of others behind it. Whoever wants to see
        // what is before an element has all of that, and the rest is asked for once it is drawn.
        let has_end = !has_after(count)
            || last < count
            || end.is_some_and(|end| last >= end)
            || needed(start, count, has_before(start), false) + least > room
            || is_most;
        let shown = self.first + start as u64..self.first + last as u64;
        (part(shown), has_start && has_end)
    }
}

/// The elements of a row in one of its two forms.
trait Cells {
    fn texts(&self) -> Vec<&str>;

    /// Makes `widths` as wide as the elements are, if they are not wider already.
    fn widen(&self, widths: &mut [usize]);
}

impl Cells for Vec<String> {
    fn texts(&self) -> Vec<&str> {
        self.iter().map(String::as_str).collect()
    }

    fn widen(&self, widths: &mut [usize]) {
        for (width, cell) in widths.iter_mut().zip(self) {
            *width = cell.width().max(*width);
        }
    }
}

impl Cells for String {
    fn texts(&self) -> Vec<&str> {
        self.char_indices()
            .map(|(at, character)| &self[at..at + character.len_utf8()])
            .collect()
    }

    /// Each character has one column.
    fn widen(&self, _: &mut [usize]) {}
}

fn digits(number: u64) -> usize {
    number.checked_ilog10().unwrap_or(0) as usize + 1
}

/// The name of a function without its parameters: `solve(int, int)` is `solve`.
fn title(function: &Function) -> String {
    if function.is_main {
        return "main".into();
    }
    // GCC marks a function that returns a string.
    let name = function.name.replace("[abi:cxx11]", "");
    // The last parenthesis that is in no other one. A long name is cut off, often in the middle of
    // its parameters, so their end cannot be looked for.
    let mut depth = 0_usize;
    let mut parameters = 0;
    for (at, character) in name.char_indices() {
        match character {
            '(' => {
                if depth == 0 {
                    parameters = at;
                }
                depth += 1;
            }
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let name = if parameters > 0 {
        &name[..parameters]
    } else {
        &name
    };
    // That of a class has the class before it. GDB tells nothing else of a lambda.
    if name == "operator()" || name.starts_with("operator()<") {
        return "lambda".into();
    }
    name.into()
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
