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

use super::page::{Block, BlockKey, Content, GAP, INDENT, Plan, Room, State, UNSUPPORTED};
use crate::debugger::{
    Function, HIDDEN, Kind, Rows, Shown, Values, Variable, VariableKey, ViewSize,
};
use crate::tui::view::{clip_text_with_ellipsis, fit_styled_row};

/// Before the name of what is folded.
pub(super) const FOLDED: &str = "▶ ";
/// Always free at the right of the arrays, so that a scrollbar there moves nothing.
const RIGHT: usize = 2;
/// What stands for the elements that are not shown.
const MORE: &str = "…";
const RANGE_GAP: &str = "   ";
const LOADING: &str = "Loading…";

const GRAY: Style = Style::new().fg(Color::DarkGray);
const SELECTED: Style = Style::new().fg(Color::Cyan);

/// What the lines are made from.
#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub(super) values: &'a Values,
    pub(super) state: &'a State,
    pub(super) room: Room,
    /// What is not there says so. Otherwise its place is empty: it comes in a moment.
    pub(super) is_late: bool,
    /// An array with one dimension that tells for a moment what is shown of it.
    pub(super) told: Option<&'a VariableKey>,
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
    /// The columns before this one are its name.
    pub(in crate::tui) name_end: usize,
    pub(in crate::tui) is_array: bool,
    pub(in crate::tui) is_folded: bool,
    /// Without any for an array with one dimension, and for one that was not read.
    pub(in crate::tui) rows: Part,
    /// The elements of a row, or its characters. A row can end before others.
    pub(in crate::tui) columns: Part,
}

/// Which elements of an array are visible, in one direction.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Part {
    pub(in crate::tui) shown: Range<u64>,
    pub(in crate::tui) total: u64,
}

impl Part {
    fn is_whole(&self) -> bool {
        self.shown.end - self.shown.start >= self.total
    }

    /// `3–12 / 1000`, counted from 0. `more` tells that there are others which were not counted.
    pub(in crate::tui) fn range(&self, more: bool) -> String {
        let Range { start, end } = self.shown;
        let more = if more { "+" } else { "" };
        format!("{start}–{} / {}{more}", end.max(start + 1) - 1, self.total)
    }
}

/// The lines on the screen, from the first one on.
pub(super) fn page(input: Input<'_>) -> Page {
    let plan = Plan::new(input.values, input.state, input.room);
    let scroll = input.state.scroll(&plan);
    let mut page = Page {
        lines: vec![Line::default(); input.room.height.min(plan.lines.saturating_sub(scroll))],
        entries: Vec::new(),
        scroll,
        total: plan.lines,
    };
    let screen = scroll..scroll + input.room.height;
    for block in plan.blocks.iter().filter(|block| block.is_in(&screen)) {
        Drawing {
            input,
            screen: screen.clone(),
            block,
            page: &mut page,
        }
        .draw();
    }
    page
}

/// Whether everything that would be on the screen was read.
pub(super) fn covers(values: &Values, state: &State, room: Room) -> bool {
    if room.width == 0 {
        return true;
    }
    let plan = Plan::new(values, state, room);
    let scroll = state.scroll(&plan);
    let screen = scroll..scroll + room.height;
    (plan.blocks.iter())
        .filter(|block| block.is_in(&screen))
        .all(|block| match &block.content {
            Content::Title(function) => block.is_folded || function.folded.is_none(),
            Content::Variable(variable) if block.is_folded => {
                !matches!(size(&variable.value), Some(Size::Rough(_)))
            }
            Content::Variable(variable) => {
                measure(block, variable, state, room, &screen).is_none_or(|it| it.is_there)
            }
            Content::TooDeep | Content::Short(..) | Content::Unsupported(..) => true,
        })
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
    /// All that is visible of it was read.
    pub(super) is_there: bool,
    /// All columns that are visible were read, whatever the rows are.
    pub(super) has_columns: bool,
}

/// `None` for what is no array, or was not read as one. `screen` are lines of the page.
pub(super) fn measure(
    block: &Block<'_>,
    variable: &Variable,
    state: &State,
    room: Room,
    screen: &Range<usize>,
) -> Option<Measured> {
    let wanted = state.array(&variable.key).column;
    match &variable.value {
        Shown::Row {
            length,
            first,
            cells,
            ..
        } => {
            let widths: Vec<_> = cells.iter().map(|cell| cell.width()).collect();
            let strip = Strip {
                first: *first,
                length: *length,
                widths: &widths,
                form: Form::ROW,
            };
            let used = INDENT + name_of(variable, room.width).width() + 3;
            let (columns, has_columns) =
                strip.shown(wanted, room.width.saturating_sub(used + RIGHT));
            Some(Measured {
                seen: 0..0,
                deciding: 0..0,
                columns,
                first: *first,
                widths,
                indices: Vec::new(),
                is_there: has_columns,
                has_columns,
            })
        }
        Shown::Table { kind, array } if array.total > 0 => Some(measure_rows(
            block,
            array,
            Form::of(*kind),
            wanted,
            room,
            screen,
        )),
        Shown::Board(array) if array.total > 0 => Some(measure_rows(
            block,
            array,
            Form::BOARD,
            wanted,
            room,
            screen,
        )),
        // It was folded when it was read.
        Shown::Folded(_) => Some(Measured {
            seen: 0..0,
            deciding: 0..0,
            columns: Part::default(),
            first: 0,
            widths: Vec::new(),
            indices: Vec::new(),
            is_there: false,
            has_columns: false,
        }),
        _ => None,
    }
}

fn measure_rows<T: Cells>(
    block: &Block<'_>,
    array: &Rows<T>,
    form: Form,
    wanted: u64,
    room: Room,
    screen: &Range<usize>,
) -> Measured {
    let seen = block.rows_in(screen);
    // Rows that come and go at the edge of the screen move nothing to the side: as long as all rows
    // of the array fit on the screen, all of them count.
    let count = (block.rows.end - block.rows.start) as usize;
    let deciding = if count <= room.height {
        block.rows.clone()
    } else {
        seen.clone()
    };
    let read = array.first..array.first + array.rows.len() as u64;
    let has_rows = deciding.is_empty() || read.start <= deciding.start && deciding.end <= read.end;
    let known = deciding.start.max(read.start)..deciding.end.min(read.end);
    let rows = if known.is_empty() {
        &array.rows[..0]
    } else {
        &array.rows[(known.start - read.start) as usize..(known.end - read.start) as usize]
    };

    let mut widths = vec![1; array.columns as usize];
    let depth = array.rows[0].indices.len();
    let mut indices = vec![1; depth];
    if depth == 1 {
        // Wide enough for every row, so that nothing moves when others come.
        indices[0] = digits(array.total - 1);
    }
    for row in rows {
        for (width, index) in indices.iter_mut().zip(&row.indices) {
            *width = digits(*index).max(*width);
        }
        if let Some(content) = &row.content {
            content.cells.widen(&mut widths);
        }
    }
    let strip = Strip {
        first: array.column,
        length: array.longest,
        widths: &widths,
        form,
    };
    let gutter = gutter(&indices);
    let (columns, has_columns) = strip.shown(wanted, room.width.saturating_sub(gutter + RIGHT));
    Measured {
        seen,
        deciding,
        columns,
        first: array.column,
        widths,
        indices,
        is_there: has_rows && has_columns,
        has_columns,
    }
}

/// How wide everything before the first element of a row is.
fn gutter(indices: &[usize]) -> usize {
    INDENT + indices.iter().sum::<usize>() + indices.len() - 1 + 3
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
        Shown::Row { length, .. } => Some(Size::Exact(length.to_string())),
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
    /// The lines of the page that are on the screen.
    screen: Range<usize>,
    block: &'a Block<'a>,
    page: &'p mut Page,
}

impl<'a> Drawing<'a, '_> {
    /// `line` is counted from the first one of the block. A line never is wider than the room.
    fn put(&mut self, line: usize, spans: Vec<Span<'static>>) {
        let line = self.block.start + line;
        if !self.screen.contains(&line) {
            return;
        }
        let width = self.input.room.width;
        let spans = Line::from(spans);
        self.page.lines[line - self.screen.start] = if spans.width() > width {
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
                    let texts = (variables[line.clone()].iter()).map(|(name, text)| {
                        clip_text_with_ellipsis(&format!("{name} = {text}"), room)
                    });
                    let text = texts.collect::<Vec<_>>().join(&" ".repeat(GAP));
                    self.put_indented(index, text, Style::new());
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

    fn entry(&mut self, name_end: usize, rows: Part, columns: Part) {
        let Self { block, screen, .. } = &*self;
        let on = |line: usize| line.clamp(screen.start, screen.end) - screen.start;
        self.page.entries.push(Entry {
            block: block.key(),
            head: screen.contains(&block.start).then(|| on(block.start)),
            lines: on(block.start)..on(block.end() - usize::from(!block.rows.is_empty())),
            name_end,
            is_array: block.array().is_some(),
            is_folded: block.is_folded,
            rows,
            columns,
        });
    }

    fn title(&mut self, function: &Function) {
        let mut spans = vec![Span::raw(title(function))];
        if self.block.is_folded {
            let count = function.folded.unwrap_or(function.variables.len() as u64);
            let noun = if count == 1 { "variable" } else { "variables" };
            spans.insert(0, Span::styled(FOLDED, GRAY));
            spans.push(Span::styled(format!("  {count} {noun}"), GRAY));
        } else if self.block.lines > 1 && self.input.is_late {
            self.put_indented(1, LOADING.into(), GRAY);
        }
        let name_end = spans.iter().map(Span::width).sum();
        self.put(0, spans);
        self.entry(name_end, Part::default(), Part::default());
    }

    /// A variable with lines of its own.
    fn variable(&mut self, variable: &Variable) {
        let is_selected = self.input.state.selected.as_ref() == Some(&variable.key);
        let style = if is_selected { SELECTED } else { Style::new() };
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
            self.entry(name_end, Part::default(), Part::default());
            return;
        }
        let Input { state, room, .. } = self.input;
        let measured = measure(self.block, variable, state, room, &self.screen);
        let (mut rows, mut columns) = Default::default();
        match (&variable.value, measured) {
            (Shown::One { text, .. }, _) => {
                head.push(Span::raw(format!(" = {text}")));
                self.put(0, head);
            }
            (Shown::Row { cells, .. }, Some(measured)) => {
                self.row(head, variable, cells, &measured);
                columns = measured.columns;
            }
            (Shown::Table { kind, array }, Some(measured)) => {
                rows = self.table(head, is_selected, array, Form::of(*kind), &measured);
                columns = measured.columns;
            }
            (Shown::Board(array), Some(measured)) => {
                rows = self.table(head, is_selected, array, Form::BOARD, &measured);
                columns = measured.columns;
            }
            (Shown::Table { .. } | Shown::Board(_), None) => {
                head.push(Span::raw(" = {}"));
                self.put(0, head);
            }
            (value, _) => {
                if let Some(reason) = reason(value) {
                    head.push(Span::styled(reason, GRAY));
                } else if self.input.is_late {
                    head.push(Span::styled(format!("  {LOADING}"), GRAY));
                }
                self.put(0, head);
            }
        }
        self.entry(name_end, rows, columns);
    }

    /// `a = {…, 37, 38, …}`
    fn row(
        &mut self,
        mut head: Vec<Span<'static>>,
        variable: &Variable,
        cells: &[String],
        measured: &Measured,
    ) {
        let columns = &measured.columns;
        head.push(Span::raw(" = "));
        if columns.shown.is_empty() && columns.total > 0 {
            if self.input.is_late {
                head.push(Span::styled(LOADING, GRAY));
            }
            self.put(0, head);
            return;
        }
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
        if self.input.told == Some(&variable.key) && !columns.is_whole() {
            // Over the last elements for that moment, so that none of them moves.
            let range = format!("  {}", columns.range(false));
            let room = self.input.room.width.saturating_sub(RIGHT + range.width());
            let line = fit_styled_row(head, room);
            head = line.spans;
            head.push(Span::styled(range, SELECTED));
        }
        self.put(0, head);
    }

    /// The name, and one line for each row below it. Returns the rows that are visible.
    fn table<T: Cells>(
        &mut self,
        head: Vec<Span<'static>>,
        is_selected: bool,
        array: &Rows<T>,
        form: Form,
        measured: &Measured,
    ) -> Part {
        let Measured { seen, columns, .. } = measured;
        let rows = Part {
            shown: seen.clone(),
            total: array.total,
        };
        let mut ranges = Vec::new();
        if is_selected {
            if !seen.is_empty() && (!rows.is_whole() || !array.is_whole) {
                ranges.push(format!("rows {}", rows.range(!array.is_whole)));
            }
            if !columns.is_whole() && !columns.shown.is_empty() {
                ranges.push(format!("cols {}", columns.range(false)));
            }
        }
        self.put_with_range(head, ranges.join(RANGE_GAP));

        let block = self.block;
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
                None if measured.indices.len() == 1 => vec![row],
                // Nobody knows them before they are read.
                None => Vec::new(),
            };
            let mut texts = vec![String::new(); measured.indices.len()];
            for (text, index) in texts.iter_mut().zip(indices) {
                *text = index.to_string();
            }
            let texts = (texts.iter().zip(&measured.indices))
                .map(|(text, width)| format!("{text:>width$}"))
                .collect::<Vec<_>>();
            let mut spans = vec![
                Span::raw(indent()),
                Span::styled(format!("{} {edge} ", texts.join(" ")), GRAY),
            ];
            let content = read.map(|read| read.content.as_ref());
            match content {
                Some(None) => spans.push(Span::styled("(unreadable)", GRAY)),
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
                _ if self.input.is_late => spans.push(Span::styled(LOADING, GRAY)),
                _ => {}
            }
            self.put(line, spans);
        }
        rows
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
    /// Which elements are visible in `room` columns, with the element `wanted` at the start. If less
    /// than that is left, the last one is at the end. At least one is visible, if any was read.
    ///
    /// Also whether that is all: with what was not read there would not be more of them, and no
    /// others.
    fn shown(&self, wanted: u64, room: usize) -> (Part, bool) {
        let part = |shown: Range<u64>| Part {
            shown,
            total: self.length,
        };
        if self.length == 0 {
            return (part(0..0), true);
        }
        let count = self.widths.len();
        let end = self.first + count as u64;
        let wanted = wanted.min(self.length - 1);
        if !(self.first..end).contains(&wanted) {
            return (part(wanted..wanted), false);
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
        let mut start = (wanted - self.first) as usize;
        if !has_after(count) {
            // Back as far as the rest still fits.
            while start > 0 && fits(start - 1, count) {
                start -= 1;
            }
        }
        let last = (start + 1..=count).rev().find(|&end| fits(start, end));
        let last = last.unwrap_or(start + 1);
        // One more takes this at least.
        let least = self.form.gap + 1;
        let is_all = match (has_after(count), start) {
            // It can be the last one, and then nothing is said of others behind it.
            (true, _) => {
                last < count
                    || needed(start, count, has_before(start), false) + least > room
                    // There are never more of them, however wide the screen is.
                    || start == 0 && self.form.gap > 0 && count >= ViewSize::MAX_COLUMNS.into()
            }
            (false, 0) if has_before(0) => needed(0, count, false, false) + least > room,
            (false, _) => true,
        };
        let shown = self.first + start as u64..self.first + last as u64;
        (part(shown), is_all)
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
