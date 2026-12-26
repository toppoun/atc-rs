//! The lines that the variables become. Nothing here knows the screen, a session, or a key: the same
//! values, places, and room always give the same lines.
//!
//! ```text
//! main
//!   n = 4    m = 5
//!
//!   a = {1, 2, 0, 2, 3}
//!
//! ▶ dp                       cols 2–5 / 8
//!   0 │ …  0      1    2      3  …
//!   1 │ … 10  10000   30     40  …
//! ```
//!
//! Everything takes only the room that the present values need, and nothing remembers how wide or
//! how high it was before: what stands below can move, but there is no room without a use.
//!
//! What was read is a part of an array that can begin before the place at which the array is shown,
//! and it holds at least as much as fits. So the end of an array is always at the edge, without a
//! gap behind it.

use std::collections::BTreeMap;
use std::ops::Range;

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::debugger::{
    Function, HIDDEN, Kind, Position, Rows, Shown, Values, Variable, VariableKey,
};
use crate::tui::view::{clip_text_with_ellipsis, fit_styled_row};

/// How many rows an array gets. The one that is selected gets more, as long as it leaves half of the
/// area to the others.
const ROWS: usize = 5;
const SELECTED_ROWS: usize = 10;

/// Before the name of the array that is selected, and before everything else in a function.
const MARK: &str = "▶ ";
const INDENT: &str = "  ";
/// Between two variables on one line.
const GAP: &str = "    ";
/// What stands for the elements that are not shown.
const MORE: &str = "…";
const RANGE_GAP: &str = "   ";

const GRAY: Style = Style::new().fg(Color::DarkGray);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Layout {
    pub(in crate::tui) lines: Vec<Line<'static>>,
    /// The arrays, from top to bottom.
    pub(in crate::tui) arrays: Vec<ArrayPlace>,
    /// Which of `arrays` is selected. One always is, if there are any.
    pub(in crate::tui) selected: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::tui) struct ArrayPlace {
    pub(in crate::tui) key: VariableKey,
    pub(in crate::tui) lines: Range<usize>,
    /// Without any for an array with one dimension, and for one that was not read.
    pub(in crate::tui) rows: Part,
    /// The elements of a row, or its characters. A row can end before others.
    pub(in crate::tui) columns: Part,
    /// Its rows are characters without anything between them.
    pub(in crate::tui) is_board: bool,
}

/// Which elements of an array are shown, in one direction.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(in crate::tui) struct Part {
    pub(in crate::tui) shown: Range<u64>,
    /// Those that are known.
    pub(in crate::tui) read: Range<u64>,
    pub(in crate::tui) total: u64,
}

impl Part {
    fn is_whole(&self) -> bool {
        self.shown.end - self.shown.start >= self.total
    }

    pub(super) fn has_more_after(&self) -> bool {
        self.shown.end < self.total
    }

    /// `3–12 / 1000`, counted from 0. `more` tells that there are others which were not counted.
    fn range(&self, more: bool) -> String {
        let Range { start, end } = self.shown;
        let more = if more { "+" } else { "" };
        format!("{start}–{} / {}{more}", end.max(start + 1) - 1, self.total)
    }

    /// From where on `most` elements have to be read so that the ones from `wanted` on are shown,
    /// or the last ones if there are not that many.
    pub(super) fn start(&self, wanted: u64, most: u16) -> u64 {
        wanted.min(self.total.saturating_sub(most.into()))
    }

    /// [`Self::start`], if there could be elements where nothing is shown now: the array became
    /// shorter or longer since it was asked for.
    pub(super) fn missing(&self, wanted: u64, most: u16) -> Option<u64> {
        let start = self.start(wanted, most);
        let before = self.shown.start == self.read.start && start < self.read.start;
        let after = self.shown.end == self.read.end
            && self.read.end < self.total
            && start > self.read.start;
        (before || after).then_some(start)
    }
}

/// `places` is where the user wants to see the arrays, `chosen` the one that they selected, and
/// `width` and `height` the room for the lines.
pub(super) fn layout(
    values: &Values,
    places: &BTreeMap<VariableKey, Position>,
    chosen: Option<&VariableKey>,
    width: usize,
    height: usize,
) -> Layout {
    // `main` stays at the top, whatever it calls.
    let functions = || values.functions.iter().rev();
    let arrays = functions().flat_map(|function| {
        let sorted = Sorted::of(function);
        sorted.rows.into_iter()
    });
    let is_chosen = |variable: &&Variable| Some(&variable.key) == chosen;
    // It keeps its mark also while it cannot be read, as before its declaration is over.
    let selected = (arrays.clone())
        .find(|it| is_chosen(it) && (is_array(&it.value) || it.value == Shown::Unreadable))
        .or_else(|| arrays.clone().find(|variable| is_array(&variable.value)))
        .map(|variable| &variable.key);

    let mut page = Page {
        places,
        selected,
        width,
        selected_rows: (height / 2).clamp(ROWS, SELECTED_ROWS),
        layout: Layout::default(),
    };
    if values.is_too_deep {
        page.push(vec![Span::raw("main")]);
        page.push(vec![
            Span::raw(INDENT),
            Span::styled("(unreadable: too deep)", GRAY),
        ]);
    }
    for function in functions() {
        page.function(function);
    }
    page.layout
}

/// Whether it can be selected. What did not fit in one reading is read once it is.
fn is_array(value: &Shown) -> bool {
    match value {
        Shown::Row { .. } | Shown::Table { .. } | Shown::Board(_) | Shown::LimitExceeded => true,
        Shown::One { .. } | Shown::Unsupported | Shown::Unreadable => false,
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

struct Page<'a> {
    places: &'a BTreeMap<VariableKey, Position>,
    selected: Option<&'a VariableKey>,
    width: usize,
    selected_rows: usize,
    layout: Layout,
}

impl Page<'_> {
    /// A line never is wider than the room.
    fn push(&mut self, spans: Vec<Span<'static>>) {
        let line = Line::from(spans);
        let line = if line.width() > self.width {
            fit_styled_row(line.spans, self.width)
        } else {
            line
        };
        self.layout.lines.push(line);
    }

    fn function(&mut self, function: &Function) {
        if !self.layout.lines.is_empty() {
            self.push(Vec::new());
        }
        self.push(vec![Span::raw(title(function))]);
        let Sorted {
            short,
            rows,
            unsupported,
        } = Sorted::of(function);
        let mut is_first = true;
        if !short.is_empty() {
            self.short(&short);
            is_first = false;
        }
        // Lines of one variable each need nothing between them.
        let mut after_line = false;
        for variable in rows {
            let is_line = !has_rows(&variable.value);
            if !(is_first || is_line && after_line) {
                self.push(Vec::new());
            }
            self.variable(variable);
            is_first = false;
            after_line = is_line;
        }
        if !unsupported.is_empty() {
            if !is_first {
                self.push(Vec::new());
            }
            self.unsupported(&unsupported);
        }
    }

    /// `n = 4    m = 5`, as many on a line as fit.
    fn short(&mut self, variables: &[(&str, &str)]) {
        let room = self.width.saturating_sub(INDENT.width());
        let mut line = String::new();
        for (name, text) in variables {
            let text = clip_text_with_ellipsis(&format!("{name} = {text}"), room);
            if !line.is_empty() && line.width() + GAP.width() + text.width() > room {
                self.push_indented(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push_str(GAP);
            }
            line.push_str(&text);
        }
        self.push_indented(line);
    }

    fn push_indented(&mut self, text: String) {
        self.push(vec![Span::raw(INDENT), Span::raw(text)]);
    }

    /// `adj, que (unsupported)`
    fn unsupported(&mut self, names: &[&str]) {
        let room = self.width.saturating_sub(INDENT.width());
        let mut line = String::new();
        for (index, name) in names.iter().enumerate() {
            let is_last = index + 1 == names.len();
            let text = format!("{name}{}", if is_last { " (unsupported)" } else { "," });
            if !line.is_empty() && line.width() + 1 + text.width() > room {
                let line = std::mem::take(&mut line);
                self.push(vec![Span::raw(INDENT), Span::styled(line, GRAY)]);
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&text);
        }
        self.push(vec![Span::raw(INDENT), Span::styled(line, GRAY)]);
    }

    /// A variable with lines of its own.
    fn variable(&mut self, variable: &Variable) {
        let is_selected = self.selected == Some(&variable.key);
        let start = self.layout.lines.len();
        let name = clip_text_with_ellipsis(&variable.name, (self.width / 2).max(1));
        let place = self.places.get(&variable.key).copied().unwrap_or_default();
        let mut head = vec![
            Span::raw(if is_selected { MARK } else { INDENT }),
            Span::raw(name),
        ];
        let (rows, columns, is_board) = match &variable.value {
            Shown::One { text, .. } => {
                head.push(Span::raw(format!(" = {text}")));
                self.push(head);
                Default::default()
            }
            Shown::Unsupported => unreachable!("it has no line of its own"),
            Shown::Unreadable | Shown::LimitExceeded => {
                let is_unreadable = variable.value == Shown::Unreadable;
                let reason = if is_unreadable {
                    " (unreadable)"
                } else {
                    " (limit exceeded)"
                };
                head.push(Span::styled(reason, GRAY));
                self.push(head);
                Default::default()
            }
            Shown::Row {
                length,
                first,
                cells,
                ..
            } => {
                let columns = self.row(head, is_selected, *first, *length, cells, place.column);
                (Part::default(), columns, false)
            }
            Shown::Table { kind, array } => {
                let form = match kind {
                    Kind::Number | Kind::Bool => Form::NUMBERS,
                    Kind::Character | Kind::Text | Kind::Pair => Form::TEXTS,
                };
                let (rows, columns) = self.table(head, is_selected, array, form, place);
                (rows, columns, false)
            }
            Shown::Board(array) => {
                let (rows, columns) = self.table(head, is_selected, array, Form::BOARD, place);
                (rows, columns, true)
            }
        };
        if is_array(&variable.value) || is_selected {
            if is_selected {
                self.layout.selected = Some(self.layout.arrays.len());
            }
            self.layout.arrays.push(ArrayPlace {
                key: variable.key.clone(),
                lines: start..self.layout.lines.len(),
                rows,
                columns,
                is_board,
            });
        }
    }

    /// `a = {…, 37, 38, …}`. Only the one that is selected tells where that is.
    fn row(
        &mut self,
        mut head: Vec<Span<'static>>,
        is_selected: bool,
        first: u64,
        length: u64,
        cells: &[String],
        wanted: u64,
    ) -> Part {
        head.push(Span::raw(" = "));
        let widths: Vec<_> = cells.iter().map(|cell| cell.width()).collect();
        let strip = Strip {
            first,
            length,
            widths: &widths,
            form: Form::ROW,
        };
        let used: usize = head.iter().map(Span::width).sum();
        let room = self.width.saturating_sub(used);
        let mut shown = strip.shown(wanted, room);
        let mut range = None;
        if is_selected && !strip.part(&shown).is_whole() {
            // The widest one that this array can have, so that it takes the same room at any place.
            let last = Part {
                shown: length - 1..length,
                total: length,
                ..Part::default()
            };
            let taken = RANGE_GAP.width() + last.range(false).width();
            if room >= taken + 12 {
                shown = strip.shown(wanted, room - taken);
                range = Some(strip.part(&shown).range(false));
            }
        }
        let part = strip.part(&shown);
        head.push(Span::raw("{"));
        if part.shown.start > 0 {
            head.push(Span::styled(MORE, GRAY));
            head.push(Span::raw(", "));
        }
        head.push(Span::raw(cells[shown].join(", ")));
        if part.has_more_after() {
            head.push(Span::raw(", "));
            head.push(Span::styled(MORE, GRAY));
        }
        head.push(Span::raw("}"));
        self.push_with_range(head, range);
        part
    }

    /// The name, and one line for each row below it.
    fn table<T: Cells>(
        &mut self,
        mut head: Vec<Span<'static>>,
        is_selected: bool,
        array: &Rows<T>,
        form: Form,
        place: Position,
    ) -> (Part, Part) {
        if array.rows.is_empty() {
            head.push(Span::raw(" = {}"));
            self.push(head);
            return Default::default();
        }
        let most = if is_selected {
            self.selected_rows
        } else {
            ROWS
        };
        let top = (place.row.min(array.total.saturating_sub(most as u64)))
            .saturating_sub(array.first)
            .min(array.rows.len() as u64 - 1) as usize;
        let shown = &array.rows[top..array.rows.len().min(top + most)];
        let first = array.first + top as u64;
        let rows = Part {
            shown: first..first + shown.len() as u64,
            read: array.first..array.first + array.rows.len() as u64,
            total: array.total,
        };

        // How wide a column is depends only on what can be seen of it.
        let contents: Vec<_> = (shown.iter())
            .map(|row| (row.content.as_ref()).map(|it| (it.length, it.cells.texts())))
            .collect();
        let known = || contents.iter().flatten();
        let mut widths = Vec::new();
        for (_, cells) in known() {
            widths.resize(widths.len().max(cells.len()), 0);
            for (width, cell) in widths.iter_mut().zip(cells) {
                *width = cell.width().max(*width);
            }
        }
        let depth = shown[0].indices.len();
        let index_widths: Vec<_> = (0..depth)
            .map(|level| {
                let widths = shown.iter().map(|row| digits(row.indices[level]));
                widths.max().unwrap_or(1)
            })
            .collect();
        let gutter = INDENT.width() + index_widths.iter().sum::<usize>() + depth - 1 + 3;
        let strip = Strip {
            first: array.column,
            length: known().map(|(length, _)| *length).max().unwrap_or(0),
            widths: &widths,
            form,
        };
        let visible = strip.shown(place.column, self.width.saturating_sub(gutter));
        let columns = strip.part(&visible);

        let mut ranges = Vec::new();
        if is_selected {
            if !rows.is_whole() || !array.is_whole {
                ranges.push(format!("rows {}", rows.range(!array.is_whole)));
            }
            if !columns.is_whole() && !columns.shown.is_empty() {
                ranges.push(format!("cols {}", columns.range(false)));
            }
        }
        self.push_with_range(head, (!ranges.is_empty()).then(|| ranges.join(RANGE_GAP)));

        let has_more_below = rows.has_more_after() || !array.is_whole;
        for (index, (row, content)) in shown.iter().zip(&contents).enumerate() {
            let indices = (row.indices.iter().zip(&index_widths))
                .map(|(at, width)| format!("{at:>width$}"))
                .collect::<Vec<_>>();
            let is_up = index == 0 && rows.shown.start > 0;
            let is_down = index + 1 == shown.len() && has_more_below;
            let edge = match (is_up, is_down) {
                (false, false) => "│",
                (true, false) => "↑",
                (false, true) => "↓",
                (true, true) => "↕",
            };
            let mut line = vec![
                Span::raw(INDENT),
                Span::styled(format!("{} {edge} ", indices.join(" ")), GRAY),
            ];
            match content {
                None => line.push(Span::styled("(unreadable)", GRAY)),
                Some((length, cells)) => {
                    let part = Range {
                        start: visible.start.min(cells.len()),
                        end: visible.end.min(cells.len()),
                    };
                    let cells = cells[part].iter().zip(&widths[visible.clone()]);
                    form.write(&mut line, cells, &columns.shown, *length);
                }
            }
            self.push(line);
        }
        (rows, columns)
    }

    /// `head`, and at the right edge what part of the array is shown.
    fn push_with_range(&mut self, mut head: Vec<Span<'static>>, range: Option<String>) {
        if let Some(range) = range {
            let used: usize = head.iter().map(Span::width).sum();
            if let Some(gap) = self.width.checked_sub(used + range.width())
                && gap >= 2
            {
                head.push(Span::raw(" ".repeat(gap)));
                head.push(Span::styled(range, GRAY));
            }
        }
        self.push(head);
    }
}

/// Whether it takes a line for each of its rows.
fn has_rows(value: &Shown) -> bool {
    match value {
        Shown::Table { array, .. } => !array.rows.is_empty(),
        Shown::Board(array) => !array.rows.is_empty(),
        _ => false,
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
    /// before that part has only the sign that there is something, and an empty one has nothing.
    fn write<'a>(
        self,
        line: &mut Vec<Span<'static>>,
        cells: impl Iterator<Item = (&'a &'a str, &'a usize)>,
        columns: &Range<u64>,
        length: u64,
    ) {
        if length == 0 {
            return;
        }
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

/// The elements that were read of a row, or of all visible rows of a table.
struct Strip<'a> {
    /// The index of the first one of them.
    first: u64,
    /// How many there are, or in the longest row.
    length: u64,
    widths: &'a [usize],
    form: Form,
}

impl Strip<'_> {
    /// Which of the elements are visible in `room` columns, with the element `wanted` at the start.
    /// If less than that is left, the last one is at the end. At least one is visible, if there are
    /// any.
    fn shown(&self, wanted: u64, room: usize) -> Range<usize> {
        let count = self.widths.len();
        if count == 0 {
            return 0..0;
        }
        let mut sums = vec![0];
        sums.extend(self.widths.iter().scan(0, |sum, width| {
            *sum += width;
            Some(*sum)
        }));
        let fits = |start: usize, end: usize| {
            let mut needed = sums[end] - sums[start] + self.form.gap * (end - start - 1);
            needed += self.form.around;
            if self.first + start as u64 > 0 {
                needed += self.form.before;
            }
            if self.first + (end as u64) < self.length {
                needed += self.form.after;
            }
            needed <= room
        };
        let mut start = usize::try_from(wanted.saturating_sub(self.first))
            .unwrap_or(usize::MAX)
            .min(count - 1);
        // Back as far as the rest still fits.
        while start > 0 && fits(start - 1, count) {
            start -= 1;
        }
        let end = (start + 1..=count).rev().find(|&end| fits(start, end));
        start..end.unwrap_or(start + 1)
    }

    fn part(&self, shown: &Range<usize>) -> Part {
        let at = |index: usize| self.first + index as u64;
        Part {
            shown: at(shown.start)..at(shown.end),
            read: at(0)..at(self.widths.len()),
            total: self.length,
        }
    }
}

/// The elements of a row in one of its two forms.
trait Cells {
    fn texts(&self) -> Vec<&str>;
}

impl Cells for Vec<String> {
    fn texts(&self) -> Vec<&str> {
        self.iter().map(String::as_str).collect()
    }
}

impl Cells for String {
    fn texts(&self) -> Vec<&str> {
        self.char_indices()
            .map(|(at, character)| &self[at..at + character.len_utf8()])
            .collect()
    }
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
