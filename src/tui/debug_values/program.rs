//! For tests: a program that stands, and what GDB reads of it for a view (`adapter/gdb_values.py`).

use crate::debugger::{
    Function, Kind, Position, Row, RowContent, Rows, Shown, Values, ValuesView, Variable,
    VariableKey,
};

/// A whole value.
#[derive(Debug, Clone)]
pub(in crate::tui) enum Whole {
    One(Kind, String),
    Row(Kind, Vec<String>),
    /// Its innermost rows with their indices.
    Table(Kind, Vec<(Vec<u64>, Vec<String>)>),
    Board(Vec<String>),
    Unsupported,
    Unreadable,
    /// It is read only while it is selected, as if there was too much before it.
    Late(Box<Whole>),
    /// It is read only while no more columns than this are asked for, as if there was too much
    /// before it otherwise.
    #[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
    // Nothing is debugged.
    Narrow(u16, Box<Whole>),
}

/// The functions that are shown, with their variables: the key is the name behind that of the
/// function.
#[derive(Debug, Clone, Default)]
pub(in crate::tui) struct Program {
    /// The function in which it stopped, and then `main`.
    pub(in crate::tui) functions: Vec<(&'static str, Vec<(&'static str, Whole)>)>,
    pub(in crate::tui) is_too_deep: bool,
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
            let at = view.positions.get(&key).copied().unwrap_or_default();
            let value = read(value, view, at, view.selected.as_ref() == Some(&key));
            Variable {
                key,
                name: name.into(),
                value,
            }
        };
        Values {
            is_too_deep: self.is_too_deep,
            functions: (self.functions.iter())
                .map(|(name, variables)| Function {
                    name: format!("{name}(int)"),
                    is_main: *name == "main",
                    variables: (variables.iter())
                        .map(|(variable, value)| read(name, variable, value))
                        .collect(),
                })
                .collect(),
        }
    }
}

/// `part` of `gdb_values.py`.
fn part(length: usize, first: u64, most: u16) -> (usize, usize) {
    let (first, most) = (first as usize, usize::from(most));
    let first = if first >= length {
        length.saturating_sub(most)
    } else {
        first
    };
    (first, most.min(length - first))
}

fn read(value: &Whole, view: &ValuesView, at: Position, is_selected: bool) -> Shown {
    let size = view.size;
    match value {
        Whole::One(kind, text) => Shown::One {
            kind: *kind,
            text: text.clone(),
        },
        Whole::Row(kind, values) => {
            let (first, count) = part(values.len(), at.column, size.columns());
            Shown::Row {
                kind: *kind,
                length: values.len() as u64,
                first: first as u64,
                cells: values[first..first + count].to_vec(),
            }
        }
        Whole::Table(kind, rows) => Shown::Table {
            kind: *kind,
            array: read_rows(
                rows,
                size.rows(),
                size.columns(),
                at,
                Vec::len,
                |row, cells| row[cells].to_vec(),
            ),
        },
        Whole::Board(rows) => {
            let rows: Vec<_> = (rows.iter().enumerate())
                .map(|(at, row)| (vec![at as u64], row.chars().collect::<Vec<_>>()))
                .collect();
            Shown::Board(read_rows(
                &rows,
                size.rows(),
                size.width(),
                at,
                Vec::len,
                |row, cells| row[cells].iter().collect(),
            ))
        }
        Whole::Unsupported => Shown::Unsupported,
        Whole::Unreadable => Shown::Unreadable,
        Whole::Late(value) if is_selected => read(value, view, at, true),
        Whole::Narrow(most, value) if size.columns() <= *most => read(value, view, at, is_selected),
        Whole::Late(_) | Whole::Narrow(..) => Shown::LimitExceeded,
    }
}

fn read_rows<T, Cells>(
    rows: &[(Vec<u64>, T)],
    most_rows: u16,
    most_columns: u16,
    at: Position,
    length: impl Fn(&T) -> usize,
    cells: impl Fn(&T, std::ops::Range<usize>) -> Cells,
) -> Rows<Cells> {
    let (first, count) = part(rows.len(), at.row, most_rows);
    let shown = &rows[first..first + count];
    let longest = shown.iter().map(|(_, row)| length(row)).max().unwrap_or(0);
    let (column, _) = part(longest, at.column, most_columns);
    Rows {
        total: rows.len() as u64,
        is_whole: true,
        first: first as u64,
        column: column as u64,
        rows: (shown.iter())
            .map(|(indices, row)| {
                let length = length(row);
                let end = length.min(column + usize::from(most_columns));
                Row {
                    indices: indices.clone(),
                    content: Some(RowContent {
                        length: length as u64,
                        cells: cells(row, column.min(end)..end),
                    }),
                }
            })
            .collect(),
    }
}
