//! For tests: a program that stands, and what GDB reads of it for a view (`adapter/values_core.py`).

use std::ops::Range;

use crate::debugger::{
    ArrayPart, Function, FunctionKey, Index, Kind, Marks, Missing, Row, RowContent, Rows, Shown,
    Space, Values, ValuesView, Variable, VariableKey, first_column, start_of,
};

/// A whole value.
#[derive(Debug, Clone)]
pub(in crate::tui) enum Whole {
    One(Kind, String),
    Row(Kind, Vec<String>),
    /// An array of characters, or a bitset with its [`Marks`].
    Line(String),
    /// Its innermost rows with their indices.
    Table(Kind, Vec<(Vec<u64>, Vec<String>)>),
    Board(Vec<String>),
    /// A `map` whose values are arrays: its innermost rows with what stands before them.
    Keyed(Vec<(Vec<Index>, Vec<String>)>),
    /// Nothing of it is there yet.
    Coming(Box<Whole>),
    /// These rows are not there for this reason, or cannot be read. An array with one dimension is the
    /// row 0.
    Without(Option<Missing>, Range<u64>, Box<Whole>),
    /// An array that tells this of itself.
    Marked(Marks, Box<Whole>),
    Unsupported,
    Unreadable,
    /// It is read only while it is asked for before all others, as if there was too much before it.
    Late(Box<Whole>),
    /// It is read only while no more columns than this are asked for, as if there was too much
    /// before it otherwise.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    // Nothing is debugged.
    Narrow(u16, Box<Whole>),
    /// It is read only while it is asked for from this row and column on, or from before them, as if
    /// the way to the others was too long.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    // Nothing is debugged.
    Far(u64, Box<Whole>),
}

/// Numbers that are the same in every run.
pub(in crate::tui) struct Random(pub(in crate::tui) u64);

impl Random {
    pub(in crate::tui) fn below(&mut self, end: u64) -> u64 {
        // The generator SplitMix64.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (mixed ^ (mixed >> 31)) % end
    }

    pub(in crate::tui) fn is_one_of(&mut self, count: u64) -> bool {
        self.below(count) == 0
    }
}

/// The functions that are shown, with their variables: the key is the name behind that of the
/// function.
#[derive(Debug, Clone, Default)]
pub(in crate::tui) struct Program {
    /// The function in which it stopped, and then `main`.
    pub(in crate::tui) functions: Vec<(&'static str, Vec<(&'static str, Whole)>)>,
    pub(in crate::tui) is_too_deep: bool,
    /// Tells the `{ }` in which the variables are declared from another one.
    pub(in crate::tui) block: &'static str,
}

pub(in crate::tui) fn number(value: impl ToString) -> Whole {
    Whole::One(Kind::Number, value.to_string())
}

pub(in crate::tui) fn texts<T: ToString>(values: impl IntoIterator<Item = T>) -> Vec<String> {
    values.into_iter().map(|value| value.to_string()).collect()
}

pub(in crate::tui) fn row<T: ToString>(values: impl IntoIterator<Item = T>) -> Whole {
    Whole::Row(Kind::Number, texts(values))
}

pub(in crate::tui) fn table<T: ToString>(rows: impl IntoIterator<Item = Vec<T>>) -> Whole {
    let rows = rows.into_iter().enumerate();
    Whole::Table(
        Kind::Number,
        rows.map(|(at, row)| (vec![at as u64], texts(row)))
            .collect(),
    )
}

/// A `map` from numbers to rows of them.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))] // Nothing is debugged.
pub(in crate::tui) fn keyed<T: ToString>(
    rows: impl IntoIterator<Item = (impl ToString, Vec<T>)>,
) -> Whole {
    let rows = rows.into_iter();
    Whole::Keyed(
        rows.map(|(key, row)| (vec![Index::Key(key.to_string())], texts(row)))
            .collect(),
    )
}

pub(in crate::tui) fn coming(value: Whole) -> Whole {
    Whole::Coming(Box::new(value))
}

/// Of `value`, these rows are not there for the reason `why`.
pub(in crate::tui) fn without(why: Missing, rows: Range<u64>, value: Whole) -> Whole {
    Whole::Without(Some(why), rows, Box::new(value))
}

pub(in crate::tui) const HEAP: Marks = Marks {
    is_heap: true,
    ..PLAIN
};
pub(in crate::tui) const BITS: Marks = Marks {
    is_bits: true,
    ..PLAIN
};
pub(in crate::tui) const STACKED_ROWS: Marks = Marks {
    has_stacked_rows: true,
    ..PLAIN
};
pub(in crate::tui) const STACKED_COLUMNS: Marks = Marks {
    has_stacked_columns: true,
    ..PLAIN
};
const KEYED: Marks = Marks {
    has_keys: true,
    ..PLAIN
};
const PLAIN: Marks = Marks {
    is_heap: false,
    is_bits: false,
    has_stacked_rows: false,
    has_stacked_columns: false,
    has_keys: false,
};

pub(in crate::tui) fn marked(marks: Marks, value: Whole) -> Whole {
    Whole::Marked(marks, Box::new(value))
}

/// Its text as `to_string()` gives it.
pub(in crate::tui) fn bitset(digits: impl Into<String>) -> Whole {
    marked(BITS, Whole::Line(digits.into()))
}

pub(in crate::tui) fn key(function: &str, name: &str) -> VariableKey {
    VariableKey::of(&format!("{function}|{name}"))
}

impl Program {
    /// It stands in `main`.
    pub(in crate::tui) fn main(variables: impl IntoIterator<Item = (&'static str, Whole)>) -> Self {
        Self::default().called("main", variables)
    }

    /// It stands in another function, which this one called.
    pub(in crate::tui) fn called(
        mut self,
        name: &'static str,
        variables: impl IntoIterator<Item = (&'static str, Whole)>,
    ) -> Self {
        let function = (name, variables.into_iter().collect());
        self.functions.insert(0, function);
        self
    }

    pub(in crate::tui) fn read(&self, view: &ValuesView) -> Values {
        let read = |function: &str, name: &str, value: &Whole| {
            let key = key(function, name);
            let part = view.parts.get(&key).copied().unwrap_or_default();
            let is_folded = view.folded.contains(&key) && folded(value).is_some();
            let marks = marks_of(value).filter(|_| !is_folded);
            let value = if view.folded.contains(&key) {
                folded(value).unwrap_or_else(|| read(value, view, part, false, None))
            } else {
                read(value, view, part, view.order.first() == Some(&key), None)
            };
            Variable {
                key,
                block: self.block.into(),
                name: name.into(),
                marks: marks
                    .filter(|_| !matches!(value, Shown::LimitExceeded | Shown::Coming(_)))
                    .unwrap_or_default(),
                value,
            }
        };
        Values {
            is_too_deep: self.is_too_deep,
            functions: (self.functions.iter())
                .map(|(name, variables)| {
                    let key = FunctionKey::of(name);
                    let is_folded = view.folded_functions.contains(&key);
                    Function {
                        key,
                        name: format!("{name}(int)"),
                        is_main: *name == "main",
                        folded: is_folded.then_some(variables.len() as u64),
                        variables: (variables.iter())
                            .filter(|_| !is_folded)
                            .map(|(variable, value)| read(name, variable, value))
                            .collect(),
                    }
                })
                .collect(),
        }
    }
}

/// Which of `length` elements come if `most` are asked for from `first` on.
fn part(length: usize, first: u64, most: u16) -> Range<usize> {
    let start = start_of(first, length as u64, most) as usize;
    start..length.min(start + usize::from(most))
}

fn marks_of(value: &Whole) -> Option<Marks> {
    match value {
        Whole::Marked(marks, _) => Some(*marks),
        Whole::Keyed(_) => Some(KEYED),
        Whole::Late(value)
        | Whole::Narrow(_, value)
        | Whole::Far(_, value)
        | Whole::Coming(value)
        | Whole::Without(_, _, value) => marks_of(value),
        _ => None,
    }
}

/// Only how long an array is.
fn folded(value: &Whole) -> Option<Shown> {
    fn lengths<T>(rows: &[T], length: impl Fn(&T) -> usize) -> Shown {
        let first = rows.first().map(&length);
        let is_even = rows.iter().all(|row| Some(length(row)) == first);
        let inner = first.map(|first| is_even.then_some(first as u64));
        Shown::Folded(
            [Some(Some(rows.len() as u64)), inner]
                .into_iter()
                .flatten()
                .collect(),
        )
    }
    match value {
        Whole::Row(_, values) => Some(Shown::Folded(vec![Some(values.len() as u64)])),
        Whole::Line(text) => Some(Shown::Folded(vec![Some(text.chars().count() as u64)])),
        Whole::Table(_, rows) => Some(lengths(rows, |(_, row)| row.len())),
        Whole::Keyed(rows) => Some(lengths(rows, |(_, row)| row.len())),
        Whole::Board(rows) => Some(lengths(rows, |row| row.chars().count())),
        Whole::Late(value)
        | Whole::Narrow(_, value)
        | Whole::Far(_, value)
        | Whole::Coming(value)
        | Whole::Without(_, _, value)
        | Whole::Marked(_, value) => folded(value),
        Whole::One(..) | Whole::Unsupported | Whole::Unreadable => None,
    }
}

/// Rows that are not there, and why.
type Lacking<'a> = (Option<Missing>, &'a Range<u64>);

fn read(
    value: &Whole,
    view: &ValuesView,
    asked: ArrayPart,
    is_first: bool,
    lacking: Option<Lacking<'_>>,
) -> Shown {
    let size = view.size;
    let column = asked.column.unwrap_or(0);
    match value {
        Whole::One(kind, text) => Shown::One {
            kind: *kind,
            text: text.clone(),
        },
        Whole::Row(kind, values) => {
            let part = part(values.len(), column, size.columns());
            let missing = lacking.and_then(|(why, _)| why);
            Shown::Row {
                kind: *kind,
                length: values.len() as u64,
                first: part.start as u64,
                cells: if missing.is_none() {
                    values[part].to_vec()
                } else {
                    Vec::new()
                },
                missing,
            }
        }
        Whole::Line(text) => {
            let text: Vec<_> = text.chars().collect();
            let part = part(text.len(), column, size.width());
            Shown::Line {
                length: text.len() as u64,
                first: part.start as u64,
                text: text[part].iter().collect(),
            }
        }
        Whole::Marked(marks, value) => {
            let asked = ArrayPart {
                column: Some(first_column(asked.column, marks.is_bits)),
                ..asked
            };
            read(value, view, asked, is_first, lacking)
        }
        Whole::Table(kind, rows) => {
            let rows: Vec<_> = (rows.iter())
                .map(|(at, row)| (at.iter().copied().map(Index::Number).collect(), row))
                .collect();
            Shown::Table {
                kind: *kind,
                array: read_rows(
                    &rows,
                    asked,
                    size.columns(),
                    lacking,
                    |row| row.len(),
                    |row, cells| row[cells].to_vec(),
                ),
            }
        }
        Whole::Keyed(rows) => Shown::Table {
            kind: Kind::Number,
            array: read_rows(
                rows,
                asked,
                size.columns(),
                lacking,
                Vec::len,
                |row, cells| row[cells].to_vec(),
            ),
        },
        Whole::Board(rows) => {
            let rows: Vec<_> = (rows.iter().enumerate())
                .map(|(at, row)| {
                    let row = row.chars().collect::<Vec<_>>();
                    (vec![Index::Number(at as u64)], row)
                })
                .collect();
            Shown::Board(read_rows(
                &rows,
                asked,
                size.width(),
                lacking,
                Vec::len,
                |row, cells| row[cells].iter().collect(),
            ))
        }
        Whole::Coming(value) => Shown::Coming(match **value {
            Whole::One(..) => Space::One,
            _ => Space::Array,
        }),
        Whole::Without(why, rows, value) => read(value, view, asked, is_first, Some((*why, rows))),
        Whole::Unsupported => Shown::Unsupported,
        Whole::Unreadable => Shown::Unreadable,
        Whole::Late(value) if is_first => read(value, view, asked, true, lacking),
        Whole::Narrow(most, value) if size.columns() <= *most => {
            read(value, view, asked, is_first, lacking)
        }
        Whole::Far(last, value) if asked.row.max(column) <= *last => {
            read(value, view, asked, is_first, lacking)
        }
        Whole::Late(_) | Whole::Narrow(..) | Whole::Far(..) => Shown::LimitExceeded,
    }
}

fn read_rows<T, Cells>(
    rows: &[(Vec<Index>, T)],
    asked: ArrayPart,
    most: u16,
    lacking: Option<Lacking<'_>>,
    length: impl Fn(&T) -> usize,
    cells: impl Fn(&T, Range<usize>) -> Cells,
) -> Rows<Cells> {
    let shown = part(rows.len(), asked.row, asked.rows);
    // Of a row that is not there nobody knows how long it is, so the part is the one that was asked for.
    let is_there = |at: usize| lacking.is_none_or(|(_, rows)| !rows.contains(&(at as u64)));
    let is_lacking = shown.clone().any(|at| !is_there(at));
    let known = (rows.iter().enumerate()).filter(|(at, _)| !is_lacking || is_there(*at));
    let longest = known.map(|(_, (_, row))| length(row)).max().unwrap_or(0);
    let longest = match asked.column {
        Some(column) if is_lacking && column < 1 << 32 => {
            longest.max(column as usize + usize::from(most))
        }
        _ => longest,
    };
    let columns = part(longest, asked.column.unwrap_or(0), most);
    Rows {
        total: rows.len() as u64,
        is_whole: true,
        first: shown.start as u64,
        longest: longest as u64,
        column: columns.start as u64,
        columns: columns.len() as u64,
        rows: (shown.clone().zip(&rows[shown]))
            .map(|(at, (indices, row))| {
                let length = length(row);
                let end = length.min(columns.end);
                Row {
                    indices: indices.clone(),
                    content: is_there(at).then(|| RowContent {
                        length: length as u64,
                        cells: cells(row, columns.start.min(end)..end),
                    }),
                    missing: lacking.filter(|_| !is_there(at)).and_then(|(why, _)| why),
                }
            })
            .collect(),
    }
}
