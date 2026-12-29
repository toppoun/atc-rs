//! For tests: a program that stands, and what GDB reads of it for a view (`adapter/values_core.py`).

use crate::debugger::{
    ArrayPart, Function, FunctionKey, Kind, Marks, Row, RowContent, Rows, Shown, Values,
    ValuesView, Variable, VariableKey, first_column, start_of,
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
const PLAIN: Marks = Marks {
    is_heap: false,
    is_bits: false,
    has_stacked_rows: false,
    has_stacked_columns: false,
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
                folded(value).unwrap_or_else(|| read(value, view, part, false))
            } else {
                read(value, view, part, view.order.first() == Some(&key))
            };
            Variable {
                key,
                block: self.block.into(),
                name: name.into(),
                marks: marks
                    .filter(|_| value != Shown::LimitExceeded)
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
fn part(length: usize, first: u64, most: u16) -> std::ops::Range<usize> {
    let start = start_of(first, length as u64, most) as usize;
    start..length.min(start + usize::from(most))
}

fn marks_of(value: &Whole) -> Option<Marks> {
    match value {
        Whole::Marked(marks, _) => Some(*marks),
        Whole::Late(value) | Whole::Narrow(_, value) | Whole::Far(_, value) => marks_of(value),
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
        Whole::Board(rows) => Some(lengths(rows, |row| row.chars().count())),
        Whole::Late(value)
        | Whole::Narrow(_, value)
        | Whole::Far(_, value)
        | Whole::Marked(_, value) => folded(value),
        Whole::One(..) | Whole::Unsupported | Whole::Unreadable => None,
    }
}

fn read(value: &Whole, view: &ValuesView, asked: ArrayPart, is_first: bool) -> Shown {
    let size = view.size;
    let column = asked.column.unwrap_or(0);
    match value {
        Whole::One(kind, text) => Shown::One {
            kind: *kind,
            text: text.clone(),
        },
        Whole::Row(kind, values) => {
            let part = part(values.len(), column, size.columns());
            Shown::Row {
                kind: *kind,
                length: values.len() as u64,
                first: part.start as u64,
                cells: values[part].to_vec(),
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
            read(value, view, asked, is_first)
        }
        Whole::Table(kind, rows) => Shown::Table {
            kind: *kind,
            array: read_rows(rows, asked, size.columns(), Vec::len, |row, cells| {
                row[cells].to_vec()
            }),
        },
        Whole::Board(rows) => {
            let rows: Vec<_> = (rows.iter().enumerate())
                .map(|(at, row)| (vec![at as u64], row.chars().collect::<Vec<_>>()))
                .collect();
            Shown::Board(read_rows(
                &rows,
                asked,
                size.width(),
                Vec::len,
                |row, cells| row[cells].iter().collect(),
            ))
        }
        Whole::Unsupported => Shown::Unsupported,
        Whole::Unreadable => Shown::Unreadable,
        Whole::Late(value) if is_first => read(value, view, asked, true),
        Whole::Narrow(most, value) if size.columns() <= *most => read(value, view, asked, is_first),
        Whole::Far(last, value) if asked.row.max(column) <= *last => {
            read(value, view, asked, is_first)
        }
        Whole::Late(_) | Whole::Narrow(..) | Whole::Far(..) => Shown::LimitExceeded,
    }
}

fn read_rows<T, Cells>(
    rows: &[(Vec<u64>, T)],
    asked: ArrayPart,
    most: u16,
    length: impl Fn(&T) -> usize,
    cells: impl Fn(&T, std::ops::Range<usize>) -> Cells,
) -> Rows<Cells> {
    let shown = part(rows.len(), asked.row, asked.rows);
    let longest = rows.iter().map(|(_, row)| length(row)).max().unwrap_or(0);
    let columns = part(longest, asked.column.unwrap_or(0), most);
    Rows {
        total: rows.len() as u64,
        is_whole: true,
        first: shown.start as u64,
        longest: longest as u64,
        column: columns.start as u64,
        columns: columns.len() as u64,
        rows: (rows[shown].iter())
            .map(|(indices, row)| {
                let length = length(row);
                let end = length.min(columns.end);
                Row {
                    indices: indices.clone(),
                    content: Some(RowContent {
                        length: length as u64,
                        cells: cells(row, columns.start.min(end)..end),
                    }),
                }
            })
            .collect(),
    }
}
