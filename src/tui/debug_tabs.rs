//! The rows above the details of the sample that is debugged: its problem, the tabs, and on the
//! Debug tab the state. They stay where they are while the details below them scroll. The keys for
//! it are in the bottom line, beside what that tells.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::app::{DetailTab, ProblemState, RunPhase, WatchApp};
use super::debug_view::{DebugDetail, MARK_TONE};
use super::view::{case_verdict, compact_elapsed_label, fit_styled_row, tone_style};

/// The details keep at least this many rows, as long as something above them can be left out.
const MIN_DETAIL_ROWS: usize = 3;

const GAP: &str = "   ";
const TAB_GAP: &str = "  ";

/// The rows, without any for everything that is not debugged.
#[derive(Debug, Default)]
pub(super) struct FixedRows {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) tabs: Vec<TabPlace>,
}

/// Where a tab can be clicked, from the top left of the rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TabPlace {
    pub(super) tab: DetailTab,
    pub(super) row: usize,
    pub(super) column: usize,
    pub(super) width: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Problem,
    Tabs,
    Blank,
    State,
    BlankBelowState,
}

/// `height` is the room for the rows and the details together.
pub(super) fn fixed_rows(app: &WatchApp, width: usize, height: usize) -> FixedRows {
    let (Some(selected), Some(problem)) = (app.shown_tab(), app.current_problem()) else {
        return FixedRows::default();
    };
    let detail = app.debug_detail();
    let mut rows = vec![Row::Problem, Row::Tabs, Row::Blank];
    if detail.is_some() {
        rows.extend([Row::State, Row::BlankBelowState]);
    }
    for row in [Row::Problem, Row::Blank, Row::BlankBelowState] {
        if rows.len() + MIN_DETAIL_ROWS <= height {
            break;
        }
        rows.retain(|it| *it != row);
    }
    rows.truncate(height);

    let mut fixed = FixedRows::default();
    for row in rows {
        let line = match row {
            Row::Problem => {
                let name = format!("{} - {}", problem.index, problem.title);
                fit_styled_row(vec![Span::raw(name)], width)
            }
            Row::Tabs => {
                let (line, places) = tabs(selected, test_heading(app, problem), width);
                let row = fixed.lines.len();
                fixed
                    .tabs
                    .extend(places.into_iter().map(|place| TabPlace { row, ..place }));
                line
            }
            Row::Blank | Row::BlankBelowState => Line::default(),
            Row::State => detail
                .as_ref()
                .map(|detail| state(app, problem, detail, width))
                .unwrap_or_default(),
        };
        fixed.lines.push(line);
    }
    fixed
}

/// What the Test tab tells of the normal test of the selected sample.
struct TestHeading {
    verdict: &'static str,
    time: Option<String>,
    style: Style,
}

fn test_heading(app: &WatchApp, problem: &ProblemState) -> TestHeading {
    let case = (app.selected_test_case()).and_then(|index| problem.run.cases.get(index));
    let finished = case.and_then(case_verdict);
    // There is no room to name another source, whose test stays visible until it ends.
    let of_another = (problem.other_source(problem.run.source.as_ref())).is_some();
    let (verdict, color) = match (problem.run.phase, finished) {
        _ if of_another => ("-", Color::DarkGray),
        (RunPhase::Queued, _) => ("Queued", Color::Yellow),
        (RunPhase::Compiling, _) => ("Compiling", Color::Yellow),
        (RunPhase::Running, None) => ("Running", Color::Yellow),
        (RunPhase::CompileError, _) => ("CE", Color::Red),
        (RunPhase::CompileTimedOut, _) => ("Compile TLE", Color::Red),
        (RunPhase::Failed, _) => ("Failed", Color::Red),
        (_, None) => ("-", Color::DarkGray),
        (_, Some((verdict, color))) => {
            return TestHeading {
                verdict,
                time: case
                    .and_then(|case| case.elapsed)
                    .map(compact_elapsed_label),
                style: Style::default().fg(color),
            };
        }
    };
    TestHeading {
        verdict,
        time: None,
        style: Style::default().fg(color),
    }
}

/// `[ Test AC 3.0ms ]    Debug`. A narrow line loses the time first, then the verdict, and the tab
/// that is not selected at last.
fn tabs(selected: DetailTab, test: TestHeading, width: usize) -> (Line<'static>, Vec<TabPlace>) {
    let TestHeading {
        verdict,
        time,
        style,
    } = test;
    let full = time.map_or(verdict.to_owned(), |time| format!("{verdict} {time}"));
    for result in [Some(full), Some(verdict.to_owned()), None] {
        let result = result.map(|text| Span::styled(text, style));
        let both = [DetailTab::Test, DetailTab::Debug];
        let (line, places) = tab_row(&both, selected, result);
        if line.width() <= width {
            return (line, places);
        }
    }
    let (line, mut places) = tab_row(&[selected], selected, None);
    for place in &mut places {
        place.width = place.width.min(width);
    }
    (fit_styled_row(line.spans, width), places)
}

fn tab_row(
    shown: &[DetailTab],
    selected: DetailTab,
    result: Option<Span<'static>>,
) -> (Line<'static>, Vec<TabPlace>) {
    let mut spans = Vec::new();
    let mut places = Vec::new();
    let mut column = 0;
    for &tab in shown {
        if column > 0 {
            spans.push(Span::raw(TAB_GAP));
            column += TAB_GAP.width();
        }
        let is_selected = tab == selected;
        // Not only by a colour: some terminals have none.
        let (before, after, name) = if is_selected {
            ("[ ", " ]", Style::default().add_modifier(Modifier::BOLD))
        } else {
            ("  ", "  ", Style::default())
        };
        let mut label = vec![Span::styled(before, name)];
        match tab {
            DetailTab::Test => {
                label.push(Span::styled("Test", name));
                if let Some(result) = &result {
                    label.extend([Span::raw(" "), result.clone()]);
                }
            }
            DetailTab::Debug => label.push(Span::styled("Debug", name)),
        }
        label.push(Span::styled(after, name));
        let width = label.iter().map(Span::width).sum();
        places.push(TabPlace {
            tab,
            row: 0,
            column,
            width,
        });
        column += width;
        spans.extend(label);
    }
    (Line::from(spans), places)
}

/// How much of the bottom line is for what stands before the keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Needed {
    /// With everything that it tells.
    pub(super) all: usize,
    /// Without what is worth less than a key. `D` is worth less than all of it.
    pub(super) least: usize,
}

impl Needed {
    /// Every letter of `text` is worth more than the keys.
    pub(super) fn whole(text: &str) -> Self {
        Self {
            all: text.width(),
            least: text.width(),
        }
    }
}

/// The least room between the keys and what stands before them.
pub(super) const KEYS_GAP: u16 = GAP.len() as u16;

/// The keys for the bottom line, which has `width` columns for them and for what stands before
/// them. A narrow one loses `D` first, then `V`, and `Esc` at last. `None` if nothing is debugged
/// here, or if there is no room for any.
pub(super) fn keys(app: &WatchApp, width: usize, needed: Needed) -> Option<String> {
    app.shown_tab()?;
    let esc = if app.debug_view().is_over() {
        "Esc Close"
    } else {
        "Esc Stop"
    };
    // In the order of the screen, with the place at which each of them is left out.
    let mut keys = vec![(3, "Tab Switch"), (1, "D Re-debug"), (4, esc)];
    if app.debug_values().is_open() {
        keys.push((2, "V Variables"));
    }
    (0..4).find_map(|left_out| {
        keys.retain(|(place, _)| *place > left_out);
        let line = keys.iter().map(|(_, key)| *key).collect::<Vec<_>>();
        let line = line.join(GAP);
        let before = if left_out == 0 {
            needed.all
        } else {
            needed.least
        };
        (before + GAP.width() + line.width() <= width).then_some(line)
    })
}

/// `sample 2 / 3   Debugging`. A narrow line loses the number, which the Samples have as well.
fn state(
    app: &WatchApp,
    problem: &ProblemState,
    detail: &DebugDetail<'_>,
    width: usize,
) -> Line<'static> {
    let mut spans = vec![Span::styled(
        detail.state.clone().into_owned(),
        tone_style(detail.tone),
    )];
    if let Some(mark) = detail.mark {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(mark, tone_style(MARK_TONE)));
    }
    let number = app.selected_test_case().map_or(0, |index| index + 1);
    let sample = format!("sample {number} / {}{GAP}", problem.sample_cases);
    let rest = spans.iter().map(Span::width).sum::<usize>();
    if sample.width() + rest <= width {
        spans.insert(0, Span::raw(sample));
    }
    fit_styled_row(spans, width)
}
