use std::{
    ops::Range,
    time::{Duration, SystemTime},
};

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};
use time::{OffsetDateTime, UtcOffset};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::app::{
    CaseSelection, CaseState, CaseVerdict, DetailMode, DetailTab, ProblemState, RunPhase,
    SidePaneMode, StressPhase, StressSetupState, UserInputEditTarget, UserInputSelection, WatchApp,
};
use super::debug_tabs::{self, KEYS_GAP, Needed};
use super::debug_values::ValuesDrawn;
use super::debug_view::{self, MARK_TONE, TitleForm, Tone};
use super::detail::{
    DetailDocument, DetailFoldAnimationFrame, DetailSectionClip, DetailSectionKind,
};
use super::detail_layout::DetailViewport;
use super::detail_layout::{DetailLayout, animated_body_clip};
use super::detail_scrollbar::{
    DetailScrollbarGeometry, DetailScrollbarInteraction, DetailScrollbarPixelGeometry,
    VerticalScrollbarGeometry, render_detail_scrollbar,
};
use super::mouse::MouseMode;
use super::submission::{
    SubmissionDisplayState, SubmissionHistoryEntry, SubmissionTone, SubmissionViewState,
    TuiSubmissionAttemptState, TuiSubmissionState, UserVisibleSubmissionState,
};
use super::template_modal::{OpenTemplateModal, TemplateRow, TemplateStatus};
use super::{
    CommandPalette, FrontendAction, FrontendActionAvailability, OpenSourceModal,
    RefreshContestModal, RefreshContestModalState, SubmitModal, SwitchContestModal,
    SwitchContestModalState,
};
use crate::atcoder::submission_tracking::SubmissionStatus;
use crate::language::Language;

const SIDE_PANE_WIDTH: u16 = 20;
const MIN_DETAIL_WIDTH: u16 = 30;
const MIN_SIDE_PANE_LAYOUT_WIDTH: u16 = SIDE_PANE_WIDTH + MIN_DETAIL_WIDTH;
const COMMANDS_HINT: &str = ": commands";
const FOOTER_HINT_GAP: &str = "   ";
const RECEIPT_SEPARATOR: &str = " │ ";
/// Between the index of a problem and its title.
const TITLE_GAP: &str = " - ";
const NO_SUBMISSIONS: &str = "No submissions yet";
const TITLE_SEPARATOR: &str = " │ ";
/// With less than this, the top line shows only what is debugged: not even a contest ID fits.
const MIN_TITLE_LEFT_WIDTH: usize = 8;
const SUBMISSION_TIME_UNAVAILABLE: &str = "--:--:--";
const COMMAND_PALETTE_WIDTH: u16 = 76;
const COMMAND_PALETTE_BORDER_ROWS: u16 = 2;
const COMMAND_PALETTE_COMMAND_ROW_OFFSET: u16 = 2;
const COMMAND_PALETTE_ROWS_AFTER_COMMANDS: u16 = 3;
const COMMAND_PALETTE_FIXED_HEIGHT: u16 = COMMAND_PALETTE_BORDER_ROWS
    + COMMAND_PALETTE_COMMAND_ROW_OFFSET
    + COMMAND_PALETTE_ROWS_AFTER_COMMANDS;
const COMMAND_PALETTE_MAX_VISIBLE_COMMANDS: usize = 10;
const COMMAND_PALETTE_LABEL_WIDTH: usize = 18;
const COMMAND_PALETTE_SCROLLBAR_GUTTER_WIDTH: u16 = 2;
pub(super) const SUBMISSION_ANIMATION_PHASE_DURATION: Duration = Duration::from_millis(350);
const SUBMISSION_ANIMATION_PHASES: u128 = 4;
const SUBMISSION_ANIMATION_SUFFIX_WIDTH: usize = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SubmissionAnimationPhase(u8);

impl SubmissionAnimationPhase {
    pub(super) fn from_elapsed(elapsed: Duration) -> Self {
        let phase = (elapsed.as_millis() / SUBMISSION_ANIMATION_PHASE_DURATION.as_millis()
            % SUBMISSION_ANIMATION_PHASES) as u8;
        Self(phase)
    }

    #[cfg(test)]
    const fn suffix(self) -> &'static str {
        match self.0 {
            0 => "",
            1 => ".",
            2 => "..",
            _ => "...",
        }
    }

    const fn padded_suffix(self) -> &'static str {
        match self.0 {
            0 => "   ",
            1 => ".  ",
            2 => ".. ",
            _ => "...",
        }
    }
}

fn submission_state_is_unfinished(state: UserVisibleSubmissionState) -> bool {
    matches!(
        state,
        UserVisibleSubmissionState::Attempt(TuiSubmissionAttemptState::Submitting)
            | UserVisibleSubmissionState::Current(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge
                    | SubmissionStatus::WaitingForRejudge
                    | SubmissionStatus::Judging
                    | SubmissionStatus::JudgingProgress { .. }
            ))
    )
}

pub(super) fn submission_animation_target(state: SubmissionDisplayState) -> bool {
    state
        .effective()
        .is_some_and(submission_state_is_unfinished)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CommandPaletteLayout {
    area: Rect,
    inner_area: Rect,
    query_area: Rect,
    command_area: Rect,
    list_area: Rect,
    scrollbar_gutter: Option<Rect>,
    status_area: Rect,
    help_area: Rect,
    command_capacity: usize,
    viewport: Range<usize>,
    show_scrollbar: bool,
    list_width: usize,
}

fn command_palette_viewport(total: usize, selected: usize, capacity: usize) -> Range<usize> {
    if total == 0 || capacity == 0 {
        return 0..0;
    }

    let capacity = capacity.min(total);
    let selected = selected.min(total - 1);
    let start = selected.saturating_add(1).saturating_sub(capacity);
    start..start.saturating_add(capacity).min(total)
}

fn command_palette_layout(frame_area: Rect, total: usize, selected: usize) -> CommandPaletteLayout {
    let desired_command_rows = total.clamp(1, COMMAND_PALETTE_MAX_VISIBLE_COMMANDS);
    let desired_height = COMMAND_PALETTE_FIXED_HEIGHT
        .saturating_add(u16::try_from(desired_command_rows).unwrap_or(u16::MAX));
    let width = frame_area.width.min(COMMAND_PALETTE_WIDTH);
    let height = frame_area.height.min(desired_height);
    let area = Rect::new(
        frame_area
            .x
            .saturating_add(frame_area.width.saturating_sub(width) / 2),
        frame_area
            .y
            .saturating_add(frame_area.height.saturating_sub(height) / 2),
        width,
        height,
    );
    let inner_area = Block::default().borders(Borders::ALL).inner(area);
    let command_capacity =
        usize::from(height.saturating_sub(COMMAND_PALETTE_FIXED_HEIGHT)).min(desired_command_rows);
    let viewport = command_palette_viewport(total, selected, command_capacity);
    let command_area = clipped_rect(
        inner_area,
        COMMAND_PALETTE_COMMAND_ROW_OFFSET,
        u16::try_from(command_capacity).unwrap_or(u16::MAX),
    );
    let show_scrollbar = total > command_capacity
        && command_capacity > 0
        && inner_area.width > COMMAND_PALETTE_SCROLLBAR_GUTTER_WIDTH;
    let scrollbar_gutter = show_scrollbar.then(|| {
        Rect::new(
            command_area.x.saturating_add(
                command_area
                    .width
                    .saturating_sub(COMMAND_PALETTE_SCROLLBAR_GUTTER_WIDTH),
            ),
            command_area.y,
            COMMAND_PALETTE_SCROLLBAR_GUTTER_WIDTH.min(command_area.width),
            command_area.height,
        )
    });
    let list_area = command_palette_list_area(command_area, scrollbar_gutter);
    let list_width = list_area.width;
    let status_row = COMMAND_PALETTE_COMMAND_ROW_OFFSET
        .saturating_add(u16::try_from(command_capacity).unwrap_or(u16::MAX));

    CommandPaletteLayout {
        area,
        inner_area,
        query_area: clipped_rect(inner_area, 0, 1),
        command_area,
        list_area,
        scrollbar_gutter,
        status_area: clipped_rect(inner_area, status_row, 1),
        help_area: clipped_rect(inner_area, status_row.saturating_add(2), 1),
        command_capacity,
        viewport,
        show_scrollbar,
        list_width: usize::from(list_width),
    }
}

pub(super) fn command_palette_list_area(
    command_area: Rect,
    scrollbar_gutter: Option<Rect>,
) -> Rect {
    Rect::new(
        command_area.x,
        command_area.y,
        command_area
            .width
            .saturating_sub(scrollbar_gutter.map_or(0, |gutter| gutter.width)),
        command_area.height,
    )
}

fn clipped_rect(area: Rect, row_offset: u16, height: u16) -> Rect {
    let row_offset = row_offset.min(area.height);
    Rect::new(
        area.x,
        area.y.saturating_add(row_offset),
        area.width,
        height.min(area.height.saturating_sub(row_offset)),
    )
}

fn fit_command_palette_row(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }

    let text_width = UnicodeWidthStr::width(text);
    if text_width <= width {
        let mut fitted = text.to_string();
        fitted.push_str(&" ".repeat(width - text_width));
        return fitted;
    }

    if width == 1 {
        return text
            .graphemes(true)
            .find(|grapheme| UnicodeWidthStr::width(*grapheme) == 1)
            .unwrap_or(" ")
            .to_string();
    }

    let content_width = width - 1;
    let mut fitted = String::new();
    let mut fitted_width = 0usize;
    for grapheme in text.graphemes(true) {
        let grapheme_width = UnicodeWidthStr::width(grapheme);
        if fitted_width.saturating_add(grapheme_width) > content_width {
            break;
        }
        fitted.push_str(grapheme);
        fitted_width = fitted_width.saturating_add(grapheme_width);
    }
    fitted.push('…');
    fitted.push_str(&" ".repeat(width.saturating_sub(fitted_width.saturating_add(1))));
    fitted
}

pub(super) fn fit_styled_row(mut spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    if width == 0 {
        return Line::default();
    }

    let text_width = Line::from(spans.clone()).width();
    if text_width <= width {
        spans.push(Span::raw(" ".repeat(width - text_width)));
        return Line::from(spans);
    }

    if width == 1 {
        for span in spans {
            if let Some(grapheme) = span
                .content
                .graphemes(true)
                .find(|grapheme| UnicodeWidthStr::width(*grapheme) == 1)
            {
                return Line::from(Span::styled(grapheme.to_string(), span.style));
            }
        }
        return Line::raw(" ");
    }

    let content_width = width - 1;
    let mut fitted = Vec::new();
    let mut fitted_width = 0usize;
    let mut truncated = false;
    for span in spans {
        let mut content = String::new();
        for grapheme in span.content.graphemes(true) {
            let grapheme_width = UnicodeWidthStr::width(grapheme);
            if fitted_width.saturating_add(grapheme_width) > content_width {
                truncated = true;
                break;
            }
            content.push_str(grapheme);
            fitted_width = fitted_width.saturating_add(grapheme_width);
        }
        if !content.is_empty() {
            fitted.push(Span::styled(content, span.style));
        }
        if truncated {
            break;
        }
    }
    fitted.push(Span::raw("…"));
    fitted.push(Span::raw(
        " ".repeat(width.saturating_sub(fitted_width.saturating_add(1))),
    ));
    Line::from(fitted)
}

fn clip_styled_row(spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let mut clipped = Vec::new();
    let mut clipped_width = 0usize;
    for span in spans {
        let mut content = String::new();
        for grapheme in span.content.graphemes(true) {
            let grapheme_width = UnicodeWidthStr::width(grapheme);
            if clipped_width.saturating_add(grapheme_width) > width {
                if !content.is_empty() {
                    clipped.push(Span::styled(content, span.style));
                }
                return Line::from(clipped);
            }
            content.push_str(grapheme);
            clipped_width = clipped_width.saturating_add(grapheme_width);
        }
        if !content.is_empty() {
            clipped.push(Span::styled(content, span.style));
        }
    }
    Line::from(clipped)
}

fn command_palette_row(marker: &str, label: &str, shortcut: Option<&str>, width: usize) -> String {
    let shortcut = shortcut.unwrap_or("");
    let aligned = format!("{marker} {label:<COMMAND_PALETTE_LABEL_WIDTH$} {shortcut}");
    let compact = if shortcut.is_empty() {
        format!("{marker} {label}")
    } else {
        format!("{marker} {label} {shortcut}")
    };
    let base = if UnicodeWidthStr::width(aligned.as_str()) <= width {
        aligned
    } else if UnicodeWidthStr::width(compact.as_str()) <= width {
        compact
    } else {
        format!("{marker} {label}")
    };
    fit_command_palette_row(&base, width)
}

pub(super) fn command_palette_line(
    marker: &str,
    label: &str,
    shortcut: Option<&str>,
    width: usize,
    base_style: Style,
    selected: bool,
) -> Line<'static> {
    let style = if selected {
        base_style.add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        base_style
    };
    Line::styled(command_palette_row(marker, label, shortcut, width), style)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DetailSectionHeaderTarget {
    pub(super) kind: DetailSectionKind,
    pub(super) area: Rect,
    pub(super) detail_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UserInputDetailAction {
    Run,
    Edit,
    Save,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UserInputDetailActionTarget {
    pub(super) action: UserInputDetailAction,
    pub(super) area: Rect,
    pub(super) detail_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CasesRowAction {
    Select(CaseSelection),
    DeleteUserInput(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CasesRowTarget {
    pub(super) action: CasesRowAction,
    pub(super) area: Rect,
    pub(super) problem: usize,
    pub(super) revision: u64,
}

/// A tab above the details. The revision tells whether it is still where it was drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DetailTabTarget {
    pub(super) tab: DetailTab,
    pub(super) area: Rect,
    pub(super) detail_revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RenderInfo {
    pub max_detail_scroll: Option<usize>,
    pub side_pane_area: Option<Rect>,
    pub samples_area: Option<Rect>,
    pub(super) samples_body_area: Option<Rect>,
    pub(super) new_input_area: Option<Rect>,
    /// With the rows above the details that do not scroll.
    pub detail_area: Rect,
    pub(super) detail_tabs: Vec<DetailTabTarget>,
    /// For [`WatchApp::debug_values_mut`], which decides what the pointer does there.
    pub(super) debug_values: Option<ValuesDrawn>,
    pub(super) detail_scrollbar: Option<DetailScrollbarInteraction>,
    pub(super) detail_section_headers: Vec<DetailSectionHeaderTarget>,
    pub(super) user_input_detail_actions: Vec<UserInputDetailActionTarget>,
    pub(super) cases_row_targets: Vec<CasesRowTarget>,
    pub(super) editor_cursor: Option<(u16, u16)>,
    pub(super) editor_scroll_reconciliation: Option<usize>,
}

impl RenderInfo {
    pub(super) fn cases_row_target_at(
        &self,
        app: &WatchApp,
        column: u16,
        row: u16,
    ) -> Option<CasesRowTarget> {
        self.cases_row_targets.iter().copied().find(|target| {
            Some(target.problem) == app.selected_problem()
                && target.revision == app.detail_revision()
                && contains_rect(target.area, column, row)
        })
    }

    pub(super) fn detail_tab_at(
        &self,
        detail_revision: u64,
        column: u16,
        row: u16,
    ) -> Option<DetailTabTarget> {
        self.detail_tabs.iter().copied().find(|target| {
            target.detail_revision == detail_revision && contains_rect(target.area, column, row)
        })
    }

    pub(super) fn detail_section_header_at(
        &self,
        detail_revision: u64,
        column: u16,
        row: u16,
    ) -> Option<DetailSectionHeaderTarget> {
        self.detail_section_headers.iter().copied().find(|header| {
            header.detail_revision == detail_revision
                && column >= header.area.x
                && column < header.area.x.saturating_add(header.area.width)
                && row >= header.area.y
                && row < header.area.y.saturating_add(header.area.height)
        })
    }

    pub(super) fn user_input_detail_action_at(
        &self,
        detail_revision: u64,
        column: u16,
        row: u16,
    ) -> Option<UserInputDetailActionTarget> {
        self.user_input_detail_actions
            .iter()
            .copied()
            .find(|target| {
                target.detail_revision == detail_revision
                    && column >= target.area.x
                    && column < target.area.right()
                    && row >= target.area.y
                    && row < target.area.bottom()
            })
    }
}

fn cases_pane_areas(area: Rect) -> (Rect, Rect, Option<Rect>) {
    let content_width = area.width.saturating_sub(1);
    if area.height >= 2 {
        let separator = Rect::new(area.x, area.bottom().saturating_sub(2), content_width, 1);
        let action = Rect::new(area.x, area.bottom().saturating_sub(1), content_width, 1);
        let body = Rect::new(area.x, area.y, content_width, area.height.saturating_sub(2));
        (body, action, Some(separator))
    } else {
        (
            Rect::new(area.x, area.y, content_width, 0),
            Rect::new(area.x, area.y, content_width, area.height.min(1)),
            None,
        )
    }
}

fn side_pane_body_area(area: Rect) -> Rect {
    Rect::new(
        area.x,
        area.y.saturating_add(2.min(area.height)),
        area.width,
        area.height.saturating_sub(2),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FooterHintPriority {
    Primary,
    Secondary,
    Navigation,
    Additional,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FooterHint {
    label: String,
    priority: FooterHintPriority,
}

impl FooterHint {
    fn new(label: impl Into<String>, priority: FooterHintPriority) -> Self {
        Self {
            label: label.into(),
            priority,
        }
    }
}

fn push_available_footer_hint(
    hints: &mut Vec<FooterHint>,
    app: &WatchApp,
    workspace_available: bool,
    action: FrontendAction,
    label: impl Into<String>,
    priority: FooterHintPriority,
) {
    if action.availability(app, workspace_available) == FrontendActionAvailability::Available {
        hints.push(FooterHint::new(label, priority));
    }
}

fn footer_hints(app: &WatchApp, workspace_available: bool) -> Vec<FooterHint> {
    use FooterHintPriority::{Additional, Navigation, Primary, Secondary};

    let mut hints = vec![FooterHint::new(COMMANDS_HINT, Primary)];
    let on_target = app.is_on_debug_target();
    if on_target {
        hints.push(FooterHint::new("Tab switch", Primary));
        hints.push(FooterHint::new("D re-debug", Primary));
        hints.push(FooterHint::new(
            if app.debug_view().is_over() {
                "Esc close"
            } else {
                "Esc stop"
            },
            Primary,
        ));
        if app.debug_values().is_open() {
            hints.push(FooterHint::new("V variables", Primary));
        }
    }
    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::Submit,
        "t submit",
        Primary,
    );
    hints.push(FooterHint::new("q quit", Primary));

    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::ToggleSamples,
        "s pane",
        Secondary,
    );
    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::ToggleSubmissions,
        "v view",
        Secondary,
    );

    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::RunTests,
        "r rerun",
        Navigation,
    );
    if app.current_problem().is_some() {
        hints.extend([
            FooterHint::new("↑↓ case", Navigation),
            FooterHint::new("←→ problem", Navigation),
        ]);
    }

    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::StartStress,
        "S stress",
        Additional,
    );
    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::InitializeStress,
        "i initialize",
        Additional,
    );
    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::ToggleDebug,
        "d debug",
        Additional,
    );
    if !on_target {
        push_available_footer_hint(
            &mut hints,
            app,
            workspace_available,
            FrontendAction::DebugSample,
            "D debugger",
            Additional,
        );
    }
    if app.current_problem().is_some() {
        hints.push(FooterHint::new("wheel scroll", Additional));
    }
    push_available_footer_hint(
        &mut hints,
        app,
        workspace_available,
        FrontendAction::SwitchContest,
        "c contest",
        Additional,
    );

    hints.sort_by_key(|hint| hint.priority);
    hints
}

fn responsive_footer_hint_text(
    app: &WatchApp,
    workspace_available: bool,
    available_width: usize,
) -> String {
    let hints = footer_hints(app, workspace_available);
    let mut packed = String::new();
    let mut packed_width = 0usize;

    for hint in hints {
        let label_width = UnicodeWidthStr::width(hint.label.as_str());
        let gap_width = if packed.is_empty() {
            0
        } else {
            UnicodeWidthStr::width(FOOTER_HINT_GAP)
        };
        let next_width = packed_width
            .saturating_add(gap_width)
            .saturating_add(label_width);
        if next_width > available_width {
            break;
        }
        if !packed.is_empty() {
            packed.push_str(FOOTER_HINT_GAP);
        }
        packed.push_str(&hint.label);
        packed_width = next_width;
    }

    if packed.is_empty() {
        COMMANDS_HINT.to_string()
    } else {
        packed
    }
}

pub(super) fn clip_text_with_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return text
            .graphemes(true)
            .find(|grapheme| UnicodeWidthStr::width(*grapheme) == 1)
            .unwrap_or(" ")
            .to_string();
    }

    let content_width = width - 1;
    let mut clipped = String::new();
    let mut clipped_width = 0usize;
    for grapheme in text.graphemes(true) {
        let grapheme_width = UnicodeWidthStr::width(grapheme);
        if clipped_width.saturating_add(grapheme_width) > content_width {
            break;
        }
        clipped.push_str(grapheme);
        clipped_width = clipped_width.saturating_add(grapheme_width);
    }
    clipped.push('…');
    clipped
}

fn system_time_to_offset_date_time(started_at: SystemTime) -> Option<OffsetDateTime> {
    const NANOS_PER_SECOND: i128 = 1_000_000_000;
    let unix_nanos = match started_at.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => i128::from(duration.as_secs())
            .checked_mul(NANOS_PER_SECOND)?
            .checked_add(i128::from(duration.subsec_nanos()))?,
        Err(error) => {
            let duration = error.duration();
            i128::from(duration.as_secs())
                .checked_mul(NANOS_PER_SECOND)?
                .checked_add(i128::from(duration.subsec_nanos()))?
                .checked_neg()?
        }
    };
    OffsetDateTime::from_unix_timestamp_nanos(unix_nanos).ok()
}

fn submission_time_label_at_offset(timestamp: OffsetDateTime, offset: UtcOffset) -> Option<String> {
    let local = timestamp.checked_to_offset(offset)?;
    Some(format!(
        "{:02}:{:02}:{:02}",
        local.hour(),
        local.minute(),
        local.second()
    ))
}

fn submission_full_datetime_label_at_offset(
    timestamp: OffsetDateTime,
    offset: UtcOffset,
) -> Option<String> {
    let local = timestamp.checked_to_offset(offset)?;
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.year(),
        u8::from(local.month()),
        local.day(),
        local.hour(),
        local.minute(),
        local.second()
    ))
}

fn submission_offset_label(offset: UtcOffset) -> Option<String> {
    let seconds = offset.whole_seconds();
    if seconds % 60 != 0 {
        return None;
    }
    let absolute = seconds.checked_abs()?;
    let hours = absolute.checked_div(60 * 60)?;
    let minutes = absolute.checked_rem(60 * 60)?.checked_div(60)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let sign = if seconds < 0 { '-' } else { '+' };
    Some(format!("{sign}{hours:02}{minutes:02}"))
}

fn submission_zoned_datetime_label_at_offset(
    timestamp: OffsetDateTime,
    offset: UtcOffset,
) -> Option<String> {
    let full = submission_full_datetime_label_at_offset(timestamp, offset)?;
    let offset = submission_offset_label(offset)?;
    Some(format!("{full} {offset}"))
}

#[cfg(test)]
fn submission_time_label(started_at: SystemTime) -> String {
    system_time_to_offset_date_time(started_at)
        .and_then(|timestamp| {
            let offset = UtcOffset::local_offset_at(timestamp).ok()?;
            submission_time_label_at_offset(timestamp, offset)
        })
        .unwrap_or_else(|| SUBMISSION_TIME_UNAVAILABLE.to_string())
}

fn submission_datetime_labels(
    entry: &SubmissionHistoryEntry,
) -> (String, Option<String>, Option<String>) {
    if let Some(submitted_at) = entry.submitted_at {
        let offset = submitted_at.offset();
        let short = submission_time_label_at_offset(submitted_at, offset)
            .unwrap_or_else(|| SUBMISSION_TIME_UNAVAILABLE.to_string());
        let full = submission_full_datetime_label_at_offset(submitted_at, offset);
        let zoned = submission_zoned_datetime_label_at_offset(submitted_at, offset);
        return (short, full, zoned);
    }

    let Some(timestamp) = system_time_to_offset_date_time(entry.started_at) else {
        return (SUBMISSION_TIME_UNAVAILABLE.to_string(), None, None);
    };
    let Ok(offset) = UtcOffset::local_offset_at(timestamp) else {
        return (SUBMISSION_TIME_UNAVAILABLE.to_string(), None, None);
    };
    let short = submission_time_label_at_offset(timestamp, offset)
        .unwrap_or_else(|| SUBMISSION_TIME_UNAVAILABLE.to_string());
    let full = submission_full_datetime_label_at_offset(timestamp, offset);
    let zoned = submission_zoned_datetime_label_at_offset(timestamp, offset);
    (short, full, zoned)
}

fn receipt_problem_label(current_contest_id: &str, entry: &SubmissionHistoryEntry) -> String {
    match entry
        .problem_title
        .as_deref()
        .filter(|title| !title.is_empty())
    {
        Some(title) => format!("{}{TITLE_GAP}{title}", entry.problem_index),
        None if entry.key.contest_id == current_contest_id => entry.problem_index.clone(),
        None => format!("{}/{}", entry.key.contest_id, entry.problem_index),
    }
}

fn empty_receipt_line(width: usize) -> Line<'static> {
    const FULL: &str = "No submissions yet │ ? shortcuts │ : commands";
    const DISCOVERY: &str = "? shortcuts │ : commands";
    const COMPACT: &str = "? │ :";
    const PLAIN: &str = "? :";
    const MINIMAL: &str = "?";
    let text = [FULL, DISCOVERY, COMPACT, PLAIN, MINIMAL, ""]
        .into_iter()
        .find(|candidate| UnicodeWidthStr::width(*candidate) <= width)
        .unwrap_or("");
    Line::styled(text, submission_tone_style(SubmissionTone::None))
}

fn receipt_metric_labels(state: UserVisibleSubmissionState) -> (Option<String>, Option<String>) {
    let UserVisibleSubmissionState::Current(TuiSubmissionState::Status(
        SubmissionStatus::Finished(result),
    )) = state
    else {
        return (None, None);
    };
    let runtime = result.execution_time_ms;
    let memory = result.memory_kib;
    (
        runtime.map(|milliseconds| format!("{milliseconds} ms")),
        memory.map(|kibibytes| format!("{kibibytes} KiB")),
    )
}

fn submission_receipt_line(
    current_contest_id: &str,
    entry: Option<&SubmissionHistoryEntry>,
    width: usize,
    animation_phase: SubmissionAnimationPhase,
) -> Line<'static> {
    let Some(entry) = entry else {
        return empty_receipt_line(width);
    };
    let Some(state) = entry.state.effective() else {
        return empty_receipt_line(width);
    };

    let problem_label = receipt_problem_label(current_contest_id, entry);
    let problem_width = UnicodeWidthStr::width(problem_label.as_str());
    let problem_index_width = UnicodeWidthStr::width(entry.problem_index.as_str()).max(1);
    let base_status_spans = submission_status_spans(state);
    let base_status_width = Line::from(base_status_spans.clone()).width();
    let reserve_animation_suffix = submission_state_is_unfinished(state)
        && base_status_width
            .saturating_add(SUBMISSION_ANIMATION_SUFFIX_WIDTH)
            .saturating_add(UnicodeWidthStr::width("│"))
            .saturating_add(problem_index_width)
            <= width;
    let mut status_spans = base_status_spans;
    if reserve_animation_suffix {
        status_spans.push(Span::styled(
            animation_phase.padded_suffix(),
            submission_tone_style(SubmissionTone::Active),
        ));
    }
    let status_width = Line::from(status_spans.clone()).width();
    if width <= status_width {
        return clip_styled_row(status_spans, width);
    }

    let separator = if status_width
        .saturating_add(UnicodeWidthStr::width(RECEIPT_SEPARATOR))
        .saturating_add(problem_index_width)
        <= width
    {
        RECEIPT_SEPARATOR
    } else {
        "│"
    };
    let separator_width = UnicodeWidthStr::width(separator);
    let (short_time_label, full_datetime_label, zoned_datetime_label) =
        submission_datetime_labels(entry);
    let short_time_width = UnicodeWidthStr::width(short_time_label.as_str());
    let short_language_width = UnicodeWidthStr::width(entry.language_label.as_str());
    let (runtime_label, memory_label) = receipt_metric_labels(state);

    let mandatory_width = separator_width
        .saturating_add(status_width)
        .saturating_add(problem_index_width);
    if width < mandatory_width {
        return clip_styled_row(status_spans, width);
    }

    let base_width = problem_width
        .saturating_add(separator_width)
        .saturating_add(status_width);
    let mut optional_width = 0usize;
    let mut lower_priority_blocked = false;
    let mut include = |field_width: Option<usize>| {
        let Some(field_width) = field_width else {
            return false;
        };
        if lower_priority_blocked {
            return false;
        }
        let added_width = separator_width.saturating_add(field_width);
        if base_width
            .saturating_add(optional_width)
            .saturating_add(added_width)
            <= width
        {
            optional_width = optional_width.saturating_add(added_width);
            true
        } else {
            lower_priority_blocked = true;
            false
        }
    };
    let show_time = include(Some(short_time_width));
    let show_runtime = include(runtime_label.as_deref().map(UnicodeWidthStr::width));
    let show_memory = include(memory_label.as_deref().map(UnicodeWidthStr::width));
    let show_language = include((!entry.language_label.is_empty()).then_some(short_language_width));
    drop(include);

    let mut time_label = short_time_label;
    let mut language_label = entry.language_label.clone();
    let full_problem_base = problem_width
        .saturating_add(separator_width)
        .saturating_add(status_width);

    if show_language
        && !lower_priority_blocked
        && let Some(official_label) = entry
            .official_language_label
            .as_ref()
            .filter(|label| !label.is_empty() && *label != &language_label)
    {
        let official_width = UnicodeWidthStr::width(official_label.as_str());
        let upgraded_optional_width = optional_width
            .saturating_sub(short_language_width)
            .saturating_add(official_width);
        if full_problem_base.saturating_add(upgraded_optional_width) <= width {
            optional_width = upgraded_optional_width;
            language_label = official_label.clone();
        } else {
            lower_priority_blocked = true;
        }
    }

    if show_time
        && !lower_priority_blocked
        && let Some(full_label) = full_datetime_label
    {
        let full_width = UnicodeWidthStr::width(full_label.as_str());
        let upgraded_optional_width = optional_width
            .saturating_sub(short_time_width)
            .saturating_add(full_width);
        if full_problem_base.saturating_add(upgraded_optional_width) <= width {
            optional_width = upgraded_optional_width;
            time_label = full_label;

            if let Some(zoned_label) = zoned_datetime_label {
                let zoned_width = UnicodeWidthStr::width(zoned_label.as_str());
                let upgraded_optional_width = optional_width
                    .saturating_sub(full_width)
                    .saturating_add(zoned_width);
                if full_problem_base.saturating_add(upgraded_optional_width) <= width {
                    optional_width = upgraded_optional_width;
                    time_label = zoned_label;
                }
            }
        }
    }
    let available_problem_width = width.saturating_sub(
        optional_width
            .saturating_add(separator_width)
            .saturating_add(status_width),
    );

    let mut spans = Vec::new();
    if show_time {
        spans.push(Span::raw(time_label));
        spans.push(Span::raw(separator));
    }
    let displayed_problem = if available_problem_width <= problem_index_width.saturating_add(1) {
        clip_text_with_ellipsis(&entry.problem_index, available_problem_width)
    } else {
        clip_text_with_ellipsis(&problem_label, available_problem_width)
    };
    spans.push(Span::styled(
        displayed_problem,
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    ));
    if show_language {
        spans.push(Span::raw(separator));
        spans.push(Span::raw(language_label));
    }
    spans.push(Span::raw(separator));
    spans.extend(status_spans);
    if show_runtime {
        spans.push(Span::raw(separator));
        spans.push(Span::raw(
            runtime_label.expect("a selected runtime field must have a label"),
        ));
    }
    if show_memory {
        spans.push(Span::raw(separator));
        spans.push(Span::raw(
            memory_label.expect("a selected memory field must have a label"),
        ));
    }
    clip_styled_row(spans, width)
}

/// A receipt beside the keys of the debugging. It gives up the title of the problem first, and then
/// what every receipt does.
struct ReceiptBesideKeys {
    entry: SubmissionHistoryEntry,
    /// Its short form. A date, a time zone, and the official name of the language are only for room
    /// that is left.
    needed: Needed,
}

impl ReceiptBesideKeys {
    fn new(
        current_contest_id: &str,
        entry: &SubmissionHistoryEntry,
        state: UserVisibleSubmissionState,
    ) -> Self {
        let mut entry = entry.clone();
        // Without a title, an index alone would be taken for one of the contest that is shown.
        if entry.key.contest_id != current_contest_id {
            entry.problem_index = format!("{}/{}", entry.key.contest_id, entry.problem_index);
        }
        let mut status = Line::from(submission_status_spans(state)).width();
        if submission_state_is_unfinished(state) {
            status += SUBMISSION_ANIMATION_SUFFIX_WIDTH;
        }
        let least = entry.problem_index.width() + RECEIPT_SEPARATOR.width() + status;
        let (time, _, _) = submission_datetime_labels(&entry);
        let (runtime, memory) = receipt_metric_labels(state);
        let fields = [
            Some(time),
            Some(entry.language_label.clone()).filter(|label| !label.is_empty()),
            runtime,
            memory,
        ];
        let fields = fields.iter().flatten();
        let fields = fields.map(|field| RECEIPT_SEPARATOR.width() + field.width());
        let title = entry.problem_title.as_deref().unwrap_or_default();
        let title = match title.width() {
            0 => 0,
            width => TITLE_GAP.width() + width,
        };
        let needed = Needed {
            all: least + title + fields.sum::<usize>(),
            least,
        };
        Self { entry, needed }
    }

    fn line(mut self, width: usize, phase: SubmissionAnimationPhase) -> Line<'static> {
        let missing = self.needed.all.saturating_sub(width);
        if missing > 0
            && let Some(title) = &mut self.entry.problem_title
        {
            let clipped = clip_text_with_ellipsis(title, title.width().saturating_sub(missing));
            // The sign that there is more tells nothing without a letter before it.
            *title = if clipped.width() > 1 {
                clipped
            } else {
                String::new()
            };
        }
        // The index has the contest already.
        let contest_id = self.entry.key.contest_id.clone();
        submission_receipt_line(&contest_id, Some(&self.entry), width, phase)
    }
}

/// What is more urgent than the submissions, for the bottom line.
fn footer_notice(app: &WatchApp) -> Option<(&str, Style)> {
    let warning = Style::default().fg(Color::Yellow);
    if let Some(notice) = &app.debug_notice {
        return Some((notice, warning));
    }
    if app.debug_view().warning {
        return Some((debug_view::WARNING, warning));
    }
    if let Some(status) = &app.saved_view_status {
        return Some((status, Style::default()));
    }
    app.selected_problem()
        .and_then(|problem| app.problems()[problem].run_rejection.as_ref())
        .map(|(_, error)| error)
        .or(app.workspace_watch_warning.as_ref())
        .map(|text| (&**text, warning))
}

pub(super) fn render_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &WatchApp,
    submission_view: Option<&SubmissionViewState>,
    workspace_available: bool,
    submission_animation_phase: SubmissionAnimationPhase,
) {
    let block = Block::default().borders(Borders::TOP);
    let content = block.inner(area);
    frame.render_widget(block, area);
    let width = usize::from(content.width);
    if app.shortcut_help_visible() {
        let hints = responsive_footer_hint_text(app, workspace_available, width);
        frame.render_widget(Paragraph::new(hints), content);
        return;
    }

    let notice = footer_notice(app);
    let entry = submission_view.and_then(|view| view.history.last());
    let receipt = entry.and_then(|entry| {
        let state = entry.state.effective()?;
        Some(ReceiptBesideKeys::new(app.contest_id(), entry, state))
    });
    let needed = match (&notice, &receipt) {
        (Some((text, _)), _) => Needed::whole(text),
        (None, Some(receipt)) => receipt.needed,
        (None, None) => Needed::whole(NO_SUBMISSIONS),
    };
    let keys = debug_tabs::keys(app, width, needed);
    let is_beside_keys = keys.is_some();
    // At the right edge, and the rest has what is left.
    let mut left = content;
    if let Some(keys) = keys {
        let taken = keys.width() as u16;
        let right = Rect {
            x: content.right() - taken,
            width: taken,
            ..content
        };
        frame.render_widget(Paragraph::new(keys), right);
        left.width = right.x - KEYS_GAP - content.x;
    }
    let width = usize::from(left.width);
    let line = match (notice, receipt) {
        (Some((text, style)), _) => Line::styled(fit_command_palette_row(text, width), style),
        (None, Some(receipt)) if is_beside_keys => receipt.line(width, submission_animation_phase),
        (None, None) if is_beside_keys => {
            Line::styled(NO_SUBMISSIONS, submission_tone_style(SubmissionTone::None))
        }
        (None, _) => {
            submission_receipt_line(app.contest_id(), entry, width, submission_animation_phase)
        }
    };
    frame.render_widget(Paragraph::new(line), left);
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FrontendOverlays<'a> {
    pub(super) switch_modal: Option<&'a SwitchContestModal>,
    pub(super) refresh_modal: Option<&'a RefreshContestModal>,
    pub(super) source_modal: Option<&'a OpenSourceModal>,
    pub(super) submit_modal: Option<&'a SubmitModal>,
    pub(super) submission_view: Option<&'a SubmissionViewState>,
    pub(super) editor_target_modal: Option<&'a OpenTemplateModal>,
    pub(super) command_palette: Option<&'a CommandPalette>,
    pub(super) submission_animation_phase: SubmissionAnimationPhase,
}

#[cfg(test)]
pub(super) fn render(
    frame: &mut Frame,
    app: &WatchApp,
    detail_layout: &mut DetailLayout,
) -> RenderInfo {
    render_with_mouse_mode(frame, app, detail_layout, MouseMode::Cells)
}

#[cfg(test)]
pub(super) fn render_with_mouse_mode(
    frame: &mut Frame,
    app: &WatchApp,
    detail_layout: &mut DetailLayout,
    mouse_mode: MouseMode,
) -> RenderInfo {
    render_frontend_with_mouse_mode(
        frame,
        app,
        detail_layout,
        mouse_mode,
        false,
        FrontendOverlays::default(),
    )
}

#[cfg(test)]
pub(super) fn render_frontend_with_mouse_mode(
    frame: &mut Frame,
    app: &WatchApp,
    detail_layout: &mut DetailLayout,
    mouse_mode: MouseMode,
    workspace_available: bool,
    overlays: FrontendOverlays<'_>,
) -> RenderInfo {
    render_frontend_with_pointer(
        frame,
        app,
        detail_layout,
        mouse_mode,
        None,
        None,
        workspace_available,
        overlays,
    )
}

pub(super) fn render_frontend_with_pointer(
    frame: &mut Frame,
    app: &WatchApp,
    detail_layout: &mut DetailLayout,
    mouse_mode: MouseMode,
    detail_pointer: Option<(u16, u16)>,
    fold_animation: Option<DetailFoldAnimationFrame>,
    workspace_available: bool,
    overlays: FrontendOverlays<'_>,
) -> RenderInfo {
    let area = frame.area();
    let current_problem = app.current_problem();

    // The selected source's file name, for example `D.2.cpp`.
    let source = current_problem
        .and_then(|problem| problem.source.as_ref())
        .map(|source| source.name().file_name().to_owned())
        .unwrap_or_else(|| "-".to_string());

    let language = current_problem
        .and_then(|problem| problem.source.as_ref())
        .map(|source| language_label(source.language()))
        .unwrap_or("-");

    let debug = debug_status(app);

    let summary = current_problem
        .map(run_summary)
        .unwrap_or_else(|| "-".to_string());

    let title_spans = vec![
        Span::raw(" "),
        Span::styled(
            app.contest_id().to_string(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(" │ "),
        Span::raw(source),
        Span::raw(" │ "),
        Span::raw(language),
        Span::raw(" │ "),
        Span::raw(debug),
        Span::raw(" │ "),
        Span::styled(summary, summary_style(current_problem)),
    ];
    // Between the corners.
    let title_width = usize::from(area.width.saturating_sub(2));
    let title = title_line(title_spans, app, title_width);

    let outer = Block::default().title(title).borders(Borders::ALL);

    let inner = outer.inner(area);

    frame.render_widget(outer, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(inner);

    // A ✓   B ✗   C …   D ·
    let problem_line = problem_status_line(app, overlays.submission_view);
    let problem_line_width = problem_line.width();
    let problem_block = Block::default().borders(Borders::BOTTOM);
    let navigation_area = problem_block.inner(rows[0]);
    let problems = Paragraph::new(problem_line).block(problem_block);

    frame.render_widget(problems, rows[0]);

    if let Some(notice) =
        current_problem.and_then(|problem| problem.user_input_sync_notice.as_deref())
    {
        render_problem_sync_notice(frame, navigation_area, problem_line_width, notice);
    }

    // 選択中sample / compile error等の詳細
    let show_side_pane = app.side_pane_enabled()
        && current_problem.is_some()
        && rows[1].width >= MIN_SIDE_PANE_LAYOUT_WIDTH;

    let (side_pane_area, detail_area) = if show_side_pane {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(SIDE_PANE_WIDTH), Constraint::Min(1)])
            .split(rows[1]);

        (Some(columns[0]), columns[1])
    } else {
        (None, rows[1])
    };

    let mut cases_row_targets = Vec::new();
    let mut samples_area = None;
    let mut samples_body_area = None;
    let mut new_input_area = None;
    if let Some(side_pane_area) = side_pane_area {
        frame.render_widget(Block::default().borders(Borders::RIGHT), side_pane_area);
        let title_area = Rect::new(
            side_pane_area.x,
            side_pane_area.y,
            side_pane_area.width.saturating_sub(1),
            side_pane_area.height.min(1),
        );
        let title = match app.side_pane_mode() {
            SidePaneMode::Samples => "Samples",
            SidePaneMode::Submissions => "Submissions",
        };
        frame.render_widget(
            Paragraph::new(Line::styled(
                title,
                Style::default().add_modifier(Modifier::BOLD),
            )),
            title_area,
        );

        let pane_body = side_pane_body_area(side_pane_area);
        match app.side_pane_mode() {
            SidePaneMode::Samples => {
                let (body, action, separator) = cases_pane_areas(pane_body);
                let (text, targets) = samples_content(app, body);
                cases_row_targets = targets;
                frame.render_widget(Paragraph::new(text), body);
                if let Some(separator) = separator {
                    frame.render_widget(Block::default().borders(Borders::TOP), separator);
                }
                frame.render_widget(Paragraph::new("+ New Input"), action);
                samples_area = Some(side_pane_area);
                samples_body_area = Some(body);
                new_input_area = (action.height > 0).then_some(action);
            }
            SidePaneMode::Submissions => {
                let text =
                    submissions_content(overlays.submission_view, app.contest_id(), pane_body);
                frame.render_widget(Paragraph::new(text), pane_body);
            }
        }
    }

    let whole_detail_area = detail_area;
    // The variables beside the details are beside the rows above them as well.
    let mut areas = app.debug_values().areas(whole_detail_area);
    let fixed_area = areas.detail.unwrap_or(whole_detail_area);
    let fixed = debug_tabs::fixed_rows(
        app,
        usize::from(fixed_area.width),
        usize::from(fixed_area.height),
    );
    let fixed_height = fixed.lines.len() as u16;
    frame.render_widget(
        Paragraph::new(fixed.lines),
        Rect {
            height: fixed_height,
            ..fixed_area
        },
    );
    let detail_tabs = (fixed.tabs.iter())
        .map(|place| DetailTabTarget {
            tab: place.tab,
            area: Rect::new(
                fixed_area.x + place.column as u16,
                fixed_area.y + place.row as u16,
                place.width as u16,
                1,
            ),
            detail_revision: app.detail_revision(),
        })
        .collect();
    let detail_area = Rect {
        y: fixed_area.y + fixed_height,
        height: fixed_area.height - fixed_height,
        ..fixed_area
    };
    // While the variables are in their place, the details are laid out as ever, so that they come
    // back as they were, but nothing of them is drawn and nothing can be clicked.
    let detail_is_drawn = areas.detail.is_some();
    if !detail_is_drawn {
        areas.values = Some(detail_area);
    }
    let overlay_active = overlays.switch_modal.is_some()
        || overlays.refresh_modal.is_some()
        || overlays.source_modal.is_some()
        || overlays.submit_modal.is_some()
        || overlays.editor_target_modal.is_some()
        || overlays.command_palette.is_some();
    let debug_values = (app.debug_values()).draw(frame, areas, whole_detail_area, overlay_active);

    let full_detail_document = DetailDocument::from_app(app);
    let mut animation_wrap_width = detail_area.width;
    let section_clip = fold_animation.and_then(|animation| {
        animated_section_clip(&full_detail_document, animation, animation_wrap_width)
    });
    let mut detail_document = if section_clip.is_some() {
        DetailDocument::from_app_with_clip(app, section_clip)
    } else {
        full_detail_document
    };
    let viewport_height = usize::from(detail_area.height);
    let mut detail_viewport = detail_layout.viewport(
        &detail_document,
        app.detail_revision(),
        detail_area.width,
        viewport_height,
        app.detail_scroll(),
    );
    if let Some(animation) = fold_animation {
        let actual_wrap_width = detail_layout.current_wrap_width();
        if actual_wrap_width != animation_wrap_width {
            animation_wrap_width = actual_wrap_width;
            let section_clip =
                animated_section_clip(&detail_document, animation, animation_wrap_width);
            detail_document = DetailDocument::from_app_with_clip(app, section_clip);
            detail_viewport = detail_layout.viewport(
                &detail_document,
                app.detail_revision(),
                detail_area.width,
                viewport_height,
                app.detail_scroll(),
            );
        }
    }
    detail_layout.stage_analysis_command(&detail_document);
    let mut detail_section_headers: Vec<DetailSectionHeaderTarget> = detail_viewport
        .visible_section_headers
        .iter()
        .filter_map(|header| {
            let viewport_row = u16::try_from(header.viewport_row).ok()?;
            Some(DetailSectionHeaderTarget {
                kind: header.kind,
                area: Rect::new(
                    detail_area.x,
                    detail_area.y.saturating_add(viewport_row),
                    detail_area.width,
                    1,
                ),
                detail_revision: app.detail_revision(),
            })
        })
        .collect();
    let editor_cursor = editor_cursor_cell(app, &detail_document, &detail_viewport, detail_area);
    let editor_scroll_reconciliation =
        editor_scroll_reconciliation(app, &detail_viewport, viewport_height);
    if detail_is_drawn {
        frame.render_widget(Paragraph::new(detail_viewport.text), detail_area);
    } else {
        detail_section_headers.clear();
    }

    if let Some((column, row)) = editor_cursor
        && let Some(cell) = frame.buffer_mut().cell_mut((column, row))
    {
        cell.modifier.insert(Modifier::REVERSED);
    }

    let mut detail_scrollbar = None;
    if let Some(max_detail_scroll) = detail_viewport.max_scroll
        && detail_is_drawn
        && max_detail_scroll > 0
        && let Some(geometry) = DetailScrollbarGeometry::new(
            detail_area,
            max_detail_scroll,
            detail_viewport.effective_scroll,
            viewport_height,
            detail_viewport
                .exact_section_visual_rows
                .as_deref()
                .unwrap_or_default(),
        )
    {
        let pixel_geometry = match mouse_mode {
            MouseMode::Pixels {
                metrics,
                generation,
                ..
            } => DetailScrollbarPixelGeometry::new(&geometry, metrics.cell_height_px, generation),
            MouseMode::Disabled | MouseMode::Cells => None,
        };
        render_detail_scrollbar(frame, &geometry, pixel_geometry);
        if detail_viewport.exact_section_visual_rows.is_some()
            && let Some(identity) = detail_viewport.exact_layout_identity
        {
            detail_scrollbar = DetailScrollbarInteraction::new(identity, geometry, pixel_geometry);
        }
    }

    if let Some(scrollbar) = detail_scrollbar.as_ref() {
        for header in &mut detail_section_headers {
            header.area.width = scrollbar.geometry.gutter.x.saturating_sub(header.area.x);
        }
    }

    let user_input_detail_actions =
        user_input_detail_action_targets(app, &mut detail_section_headers, app.detail_revision());
    for target in &user_input_detail_actions {
        let label = match target.action {
            UserInputDetailAction::Run => "[Run]",
            UserInputDetailAction::Edit => "[Edit]",
            UserInputDetailAction::Save => "[Save]",
            UserInputDetailAction::Cancel => "[Cancel]",
        };
        frame.render_widget(Paragraph::new(label), target.area);
    }

    let render_info = RenderInfo {
        cases_row_targets,
        max_detail_scroll: detail_viewport.max_scroll,
        side_pane_area,
        samples_area,
        samples_body_area,
        new_input_area,
        detail_area: whole_detail_area,
        detail_tabs,
        debug_values,
        detail_scrollbar,
        detail_section_headers,
        user_input_detail_actions,
        editor_cursor,
        editor_scroll_reconciliation,
    };
    if !overlay_active
        && !matches!(mouse_mode, MouseMode::Disabled)
        && let Some((column, row)) = detail_pointer
    {
        if let Some(target) = render_info.cases_row_target_at(app, column, row)
            && matches!(target.action, CasesRowAction::DeleteUserInput(_))
        {
            frame.buffer_mut().set_style(
                target.area,
                Style::default().fg(Color::White).bg(Color::DarkGray),
            );
        } else if let Some(tab) = render_info.detail_tab_at(app.detail_revision(), column, row) {
            frame
                .buffer_mut()
                .set_style(tab.area, Style::default().bg(Color::DarkGray));
        } else if let Some(action) =
            render_info.user_input_detail_action_at(app.detail_revision(), column, row)
        {
            frame
                .buffer_mut()
                .set_style(action.area, Style::default().bg(Color::DarkGray));
        } else if let Some(header) =
            render_info.detail_section_header_at(app.detail_revision(), column, row)
        {
            frame
                .buffer_mut()
                .set_style(header.area, Style::default().bg(Color::DarkGray));
        } else if let Some(action) = render_info
            .new_input_area
            .filter(|area| contains_rect(*area, column, row))
        {
            frame
                .buffer_mut()
                .set_style(action, Style::default().bg(Color::DarkGray));
        }
    }

    render_footer(
        frame,
        rows[2],
        app,
        overlays.submission_view,
        workspace_available,
        overlays.submission_animation_phase,
    );

    if let Some(modal) = overlays.refresh_modal {
        render_refresh_contest_modal(frame, modal);
    } else if let Some(modal) = overlays.switch_modal {
        render_contest_open_modal(frame, modal, ContestOpenPurpose::Switch);
    } else if let Some(modal) = overlays.source_modal {
        render_open_source_modal(frame, app, modal);
    } else if let Some(modal) = overlays.submit_modal {
        render_submit_modal(frame, modal);
    } else if let Some(modal) = overlays.editor_target_modal {
        render_open_template_modal(frame, modal);
    } else if let Some(command_palette) = overlays.command_palette {
        render_command_palette(frame, app, command_palette, workspace_available);
    }

    render_info
}

/// The top line: `spans`, and what is debugged. A narrow line loses the end of `spans` first, then
/// all of it, then what is told about the source, and names at last, so that the state of what is
/// debugged always stays.
fn title_line(mut spans: Vec<Span<'static>>, app: &WatchApp, width: usize) -> Line<'static> {
    let debugging = |form| {
        let mut spans = Vec::new();
        for part in app.debug_view().title(app, form) {
            if !spans.is_empty() {
                spans.push(Span::raw(TITLE_SEPARATOR));
            }
            spans.push(Span::styled(part.text, tone_style(part.tone)));
            if let Some(mark) = part.mark {
                spans.push(Span::raw(" "));
                spans.push(Span::styled(mark, tone_style(MARK_TONE)));
            }
        }
        spans
    };
    let width_of = |spans: &[Span<'static>]| spans.iter().map(Span::width).sum::<usize>();
    let full = debugging(TitleForm::Full);
    if full.is_empty() {
        spans.push(Span::raw(" "));
        return Line::from(spans);
    }
    let left = width.saturating_sub(width_of(&full) + TITLE_SEPARATOR.width() + 1);
    let mut line = if left >= MIN_TITLE_LEFT_WIDTH {
        if width_of(&spans) > left {
            spans = fit_styled_row(spans, left).spans;
        }
        spans.push(Span::raw(TITLE_SEPARATOR));
        spans.extend(full);
        spans
    } else {
        let forms = [full, debugging(TitleForm::Unmarked)];
        let mut line = vec![Span::raw(" ")];
        line.extend(
            forms
                .into_iter()
                .find(|spans| width_of(spans) + 2 <= width)
                .unwrap_or_else(|| debugging(TitleForm::Short)),
        );
        line
    };
    if width_of(&line) >= width {
        line = fit_styled_row(line, width).spans;
    } else {
        line.push(Span::raw(" "));
    }
    Line::from(line)
}

pub(super) fn tone_style(tone: Tone) -> Style {
    match tone {
        Tone::Active => Style::default().fg(Color::Yellow),
        Tone::Debugging => Style::default().fg(Color::Cyan),
        Tone::Failed => Style::default().fg(Color::Red),
        Tone::Plain => Style::default(),
        Tone::Faint => Style::default().fg(Color::DarkGray),
    }
}

fn contains_rect(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x && column < area.right() && row >= area.y && row < area.bottom()
}

fn render_problem_sync_notice(
    frame: &mut Frame,
    navigation_area: Rect,
    navigation_width: usize,
    notice: &str,
) {
    let compact = if let Some(ordinal) = notice
        .strip_prefix("User Input ")
        .and_then(|notice| notice.strip_suffix(" was removed externally."))
        .and_then(|ordinal| ordinal.parse::<usize>().ok())
    {
        format!("! Input {ordinal} removed")
    } else if let Some(count) = notice
        .strip_suffix(" User Inputs were removed externally.")
        .and_then(|count| count.parse::<usize>().ok())
    {
        format!("! {count} inputs removed")
    } else if notice.starts_with("Could not delete User Input:") {
        "! Input delete failed".to_string()
    } else {
        "! Input sync failed".to_string()
    };
    let width = usize::from(navigation_area.width);
    // Reuse the navigation row without moving or covering any problem spans.
    // Paragraph clips the compact notice without wrapping or allocating another row.
    let start = navigation_width
        .saturating_add(2)
        .max(width.saturating_sub(compact.width()));
    if start >= width || navigation_area.height == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(compact).style(Style::default().fg(Color::Yellow)),
        Rect::new(
            navigation_area.x.saturating_add(start as u16),
            navigation_area.y,
            (width - start) as u16,
            1,
        ),
    );
}

fn user_input_detail_action_targets(
    app: &WatchApp,
    headers: &mut Vec<DetailSectionHeaderTarget>,
    detail_revision: u64,
) -> Vec<UserInputDetailActionTarget> {
    let actions: &[UserInputDetailAction] = if app.user_input_editor_active() {
        &[
            UserInputDetailAction::Save,
            UserInputDetailAction::Run,
            UserInputDetailAction::Cancel,
        ]
    } else if matches!(
        app.selected_user_input(),
        Some(UserInputSelection::Persisted(_))
    ) {
        &[UserInputDetailAction::Edit, UserInputDetailAction::Run]
    } else {
        &[]
    };
    if actions.is_empty() {
        return Vec::new();
    }
    let Some(index) = headers
        .iter()
        .position(|header| header.kind == DetailSectionKind::Input)
    else {
        return Vec::new();
    };
    let mut header = headers[index];
    if app.user_input_editor_active() {
        headers.remove(index);
    }

    let action_width = |action| match action {
        UserInputDetailAction::Run => 5_u16,
        UserInputDetailAction::Edit | UserInputDetailAction::Save => 6_u16,
        UserInputDetailAction::Cancel => 8_u16,
    };
    let labels_width = actions.iter().copied().map(action_width).sum::<u16>();
    let gaps = u16::try_from(actions.len().saturating_sub(1)).unwrap_or(u16::MAX);
    let total_width = labels_width.saturating_add(gaps);
    if header.area.width < total_width.saturating_add(4) {
        return Vec::new();
    }
    let mut x = header.area.right().saturating_sub(total_width);
    let mut targets = Vec::with_capacity(actions.len());
    for (position, action) in actions.iter().copied().enumerate() {
        let width = action_width(action);
        targets.push(UserInputDetailActionTarget {
            action,
            area: Rect::new(x, header.area.y, width, 1),
            detail_revision,
        });
        x = x.saturating_add(width);
        if position + 1 < actions.len() {
            x = x.saturating_add(1);
        }
    }
    if !app.user_input_editor_active() {
        header.area.width = targets[0].area.x.saturating_sub(header.area.x);
        headers[index] = header;
    }
    targets
}

fn editor_cursor_cell(
    app: &WatchApp,
    document: &DetailDocument<'_>,
    viewport: &DetailViewport,
    area: Rect,
) -> Option<(u16, u16)> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let cursor = document.editor_cursor()?;
    let edit = app.selected_user_input_edit()?;
    let visual = viewport.editor_cursor?;
    let viewport_row = visual.visual_row.checked_sub(viewport.effective_scroll)?;
    if viewport_row >= usize::from(area.height) {
        return None;
    }
    let local_cursor = cursor.raw_position.0.checked_sub(cursor.content_start.0)?;
    let local_start = visual
        .raw_row_start
        .0
        .saturating_sub(cursor.content_start.0)
        .min(edit.buffer().len());
    let prefix = edit.buffer().get(local_start..local_cursor)?;
    let column = u16::try_from(UnicodeWidthStr::width(prefix)).ok()?;
    let column = area.x.checked_add(column)?;
    let row = area.y.checked_add(u16::try_from(viewport_row).ok()?)?;
    (column < area.right() && row < area.bottom()).then_some((column, row))
}

fn editor_scroll_reconciliation(
    app: &WatchApp,
    viewport: &DetailViewport,
    viewport_height: usize,
) -> Option<usize> {
    if viewport_height == 0 {
        return None;
    }
    let cursor_row = viewport.editor_cursor?.visual_row;
    let top = viewport.effective_scroll;
    let bottom = top.saturating_add(viewport_height);
    let target = if cursor_row < top {
        cursor_row
    } else if cursor_row >= bottom {
        cursor_row.saturating_sub(viewport_height.saturating_sub(1))
    } else {
        return None;
    };
    let target = target.min(viewport.max_scroll?);
    (target != app.detail_scroll()).then_some(target)
}

fn animated_section_clip(
    document: &DetailDocument<'_>,
    animation: DetailFoldAnimationFrame,
    wrap_width: u16,
) -> Option<DetailSectionClip> {
    let body = document.section_body(animation.kind)?;
    let clip = animated_body_clip(body, wrap_width, animation.expanded_fraction);
    Some(DetailSectionClip {
        kind: animation.kind,
        prefix_len: clip.prefix_len,
    })
}

fn editor_modal_geometry(frame_area: Rect, desired_height: u16) -> (Rect, usize) {
    let width = frame_area.width.min(76);
    let height = frame_area.height.min(desired_height);
    let area = Rect::new(
        frame_area.x + frame_area.width.saturating_sub(width) / 2,
        frame_area.y + frame_area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let line_width = usize::from(Block::default().borders(Borders::ALL).inner(area).width);
    (area, line_width)
}

fn render_editor_modal(
    frame: &mut Frame,
    area: Rect,
    title: &'static str,
    lines: Vec<Line<'static>>,
) {
    let paragraph = Paragraph::new(Text::from(lines)).block(
        Block::default()
            .title(format!(" {title} "))
            .borders(Borders::ALL),
    );
    frame.render_widget(Clear, area);
    frame.render_widget(paragraph, area);
}

fn append_modal_error(lines: &mut Vec<Line<'static>>, error: Option<&str>, line_width: usize) {
    if let Some(error) = error {
        for line in error.lines() {
            lines.push(Line::styled(
                fit_command_palette_row(line, line_width),
                Style::default().fg(Color::Red),
            ));
        }
    }
}

pub(super) fn render_open_template_modal(frame: &mut Frame, modal: &OpenTemplateModal) {
    let (area, line_width) = editor_modal_geometry(frame.area(), 15);
    let mut lines = Vec::new();
    for row in modal.rows() {
        let style = if modal.selected_language() == row.language {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
        };
        lines.push(template_row_line(&row, modal.selected_language(), line_width).style(style));
    }

    let path = modal
        .selected_path()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|error| format!("unavailable: {error}"));
    let inspection = modal.selected_inspection();
    lines.extend([
        Line::raw(""),
        Line::raw(fit_command_palette_row("Path", line_width)),
        Line::raw(fit_command_palette_row(&path, line_width)),
        Line::raw(""),
    ]);
    append_modal_error(
        &mut lines,
        modal.error.as_deref().or(inspection.detail.as_deref()),
        line_width,
    );
    let footer = inspection.action.map_or_else(
        || "[↑↓ / j/k] Select   [Esc] Close".to_string(),
        |action| {
            format!(
                "{}   [↑↓ / j/k] Select   [Esc] Close",
                action.footer_label()
            )
        },
    );
    lines.push(Line::raw(fit_command_palette_row(&footer, line_width)));
    render_editor_modal(frame, area, "Open Template", lines);
}

fn template_row_line(
    row: &TemplateRow,
    selected_language: Language,
    width: usize,
) -> Line<'static> {
    let language = language_label(row.language);
    let status = row.status.label();
    let default = if row.is_default { "Default" } else { "" };
    let marker = if row.language == selected_language {
        "> "
    } else {
        "  "
    };
    let language_width = UnicodeWidthStr::width(language);
    let filename_width = UnicodeWidthStr::width(row.filename);
    let status_width = UnicodeWidthStr::width(status);
    let default_width = UnicodeWidthStr::width(default);
    let mut gaps = [
        10usize.saturating_sub(language_width).max(1),
        14usize.saturating_sub(filename_width).max(1),
        if row.is_default {
            11usize.saturating_sub(status_width).max(1)
        } else {
            0
        },
    ];
    let minimums = [1, 1, usize::from(row.is_default)];
    let content_width = UnicodeWidthStr::width(marker)
        .saturating_add(language_width)
        .saturating_add(filename_width)
        .saturating_add(status_width)
        .saturating_add(default_width);
    let mut excess = content_width
        .saturating_add(gaps.iter().sum::<usize>())
        .saturating_sub(width);
    for index in (0..gaps.len()).rev() {
        let removable = gaps[index].saturating_sub(minimums[index]).min(excess);
        gaps[index] = gaps[index].saturating_sub(removable);
        excess = excess.saturating_sub(removable);
    }

    let status_style = match row.status {
        TemplateStatus::Ready => Style::default().fg(Color::Green),
        TemplateStatus::Missing => Style::default().fg(Color::Yellow),
        TemplateStatus::Invalid => Style::default().fg(Color::Red),
    };
    fit_styled_row(
        vec![
            Span::raw(marker),
            Span::raw(language),
            Span::raw(" ".repeat(gaps[0])),
            Span::raw(row.filename),
            Span::raw(" ".repeat(gaps[1])),
            Span::styled(status, status_style),
            Span::raw(" ".repeat(gaps[2])),
            Span::raw(default),
        ],
        width,
    )
}

fn render_open_source_modal(frame: &mut Frame, app: &WatchApp, modal: &OpenSourceModal) {
    let frame_area = frame.area();
    let width = frame_area.width.min(76);
    let height = frame_area.height.min(16);
    let area = Rect::new(
        frame_area.x + frame_area.width.saturating_sub(width) / 2,
        frame_area.y + frame_area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let line_width = usize::from(inner.width);
    let current = modal.current_language(app);
    let mut lines = vec![
        Line::raw(fit_command_palette_row(
            &format!("Problem: {}", modal.problem_index),
            line_width,
        )),
        Line::raw(""),
    ];

    for language in Language::ALL {
        let marker = if modal.selected_language() == language {
            ">"
        } else {
            " "
        };
        let mut states = Vec::new();
        if current == Some(language) {
            states.push("current");
        }
        if modal.path_for(language).is_ok_and(|path| !path.is_file()) {
            states.push("not created");
        }
        let state = if states.is_empty() {
            String::new()
        } else {
            format!("  {}", states.join(", "))
        };
        let row = fit_command_palette_row(
            &format!("{marker} {:<8}{state}", language_label(language)),
            line_width,
        );
        let style = if modal.selected_language() == language {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
        };
        lines.push(Line::styled(row, style));
    }

    let selected = modal.selected_path();
    let selected_exists = selected.as_ref().is_ok_and(|path| path.is_file());
    let destination = selected
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|error| format!("unavailable: {error}"));
    lines.extend([
        Line::raw(""),
        Line::raw(fit_command_palette_row("Destination:", line_width)),
        Line::raw(fit_command_palette_row(
            &format!("  {destination}"),
            line_width,
        )),
        Line::raw(""),
        Line::raw(fit_command_palette_row(
            if selected_exists {
                "[Enter] Open"
            } else {
                "[i] Create & Open"
            },
            line_width,
        )),
        Line::raw(fit_command_palette_row(
            "[↑/↓ or j/k] Select   [Esc] Close",
            line_width,
        )),
    ]);
    if let Some(error) = modal.error.as_deref() {
        for line in error.lines() {
            lines.push(Line::styled(
                fit_command_palette_row(line, line_width),
                Style::default().fg(Color::Red),
            ));
        }
    }

    let paragraph = Paragraph::new(Text::from(lines)).block(
        Block::default()
            .title(" Open Source ")
            .borders(Borders::ALL),
    );
    frame.render_widget(Clear, area);
    frame.render_widget(paragraph, area);
}

fn render_submit_modal(frame: &mut Frame, modal: &SubmitModal) {
    let frame_area = frame.area();
    let width = frame_area.width.min(76);
    let desired_height = 13u16
        .saturating_add(u16::try_from(modal.candidates.len()).unwrap_or(u16::MAX))
        .saturating_add(u16::from(modal.current_submission.is_some()));
    let height = frame_area.height.min(desired_height);
    let area = Rect::new(
        frame_area.x + frame_area.width.saturating_sub(width) / 2,
        frame_area.y + frame_area.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let line_width = usize::from(inner.width);
    let mut lines = vec![
        Line::raw(fit_command_palette_row(
            &format!(
                "Problem   {} - {}",
                modal.problem_index, modal.problem_title
            ),
            line_width,
        )),
        Line::raw(""),
        Line::raw(fit_command_palette_row("Source", line_width)),
    ];

    for candidate in &modal.candidates {
        let marker = if modal
            .selected_candidate()
            .is_some_and(|selected| selected.language == candidate.language)
        {
            ">"
        } else {
            " "
        };
        let file = candidate
            .path
            .file_name()
            .unwrap_or(candidate.path.as_os_str())
            .to_string_lossy();
        let row = fit_command_palette_row(
            &format!("{marker} {file:<12} {}", language_label(candidate.language)),
            line_width,
        );
        let style = if marker == ">" {
            Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::default()
        };
        lines.push(Line::styled(row, style));
    }

    lines.extend([
        Line::raw(""),
        Line::raw(fit_command_palette_row("Submit as", line_width)),
        Line::raw(fit_command_palette_row(
            &format!(
                "  {}",
                modal.policy_label().unwrap_or_else(|| "-".to_string())
            ),
            line_width,
        )),
    ]);
    if let Some(current) = modal.current_submission
        && let Some(state) = current.effective()
    {
        lines.push(padded_submission_status_line(
            "Current submission: ",
            state,
            line_width,
        ));
    }
    lines.extend([
        Line::raw(""),
        Line::raw(fit_command_palette_row(
            if modal.is_starting() {
                "Submitting..."
            } else {
                "[Enter] Submit"
            },
            line_width,
        )),
        Line::raw(fit_command_palette_row(
            "[↑/↓ or j/k] Select   [Esc] Cancel",
            line_width,
        )),
    ]);
    if let Some(error) = modal.error.as_deref() {
        for line in error.lines() {
            lines.push(Line::styled(
                fit_command_palette_row(line, line_width),
                Style::default().fg(Color::Red),
            ));
        }
    }

    let paragraph = Paragraph::new(Text::from(lines))
        .block(Block::default().title(" Submit ").borders(Borders::ALL));
    frame.render_widget(Clear, area);
    frame.render_widget(paragraph, area);
}

fn render_command_palette(
    frame: &mut Frame,
    app: &WatchApp,
    palette: &CommandPalette,
    workspace_available: bool,
) {
    let actions = palette.filtered_actions();
    let layout = command_palette_layout(frame.area(), actions.len(), palette.selected_index());
    let block = Block::default()
        .title(" Command Palette ")
        .borders(Borders::ALL);

    frame.render_widget(Clear, layout.area);
    frame.render_widget(block, layout.area);
    frame.render_widget(Clear, layout.inner_area);
    frame.render_widget(
        Paragraph::new(fit_command_palette_row(
            &format!("> {}", palette.query),
            usize::from(layout.query_area.width),
        )),
        layout.query_area,
    );

    if actions.is_empty() {
        if layout.list_area.height > 0 {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    fit_command_palette_row("  No matching commands", layout.list_width),
                    Style::default().fg(Color::DarkGray),
                )),
                layout.list_area,
            );
        }
    } else {
        let scrollbar = layout.show_scrollbar.then(|| {
            VerticalScrollbarGeometry::new(
                u16::try_from(layout.command_capacity).unwrap_or(u16::MAX),
                actions.len().saturating_sub(layout.command_capacity),
                layout.viewport.start,
                layout.command_capacity,
            )
            .expect("overflowing command viewport must have scrollbar geometry")
        });

        let mut lines = Vec::with_capacity(layout.viewport.len());
        for index in layout.viewport.clone() {
            let action = actions[index];
            let availability = action.availability(app, workspace_available);
            let marker = if palette.is_selected(index) { ">" } else { " " };

            let style = match availability {
                FrontendActionAvailability::Available => Style::default(),
                FrontendActionAvailability::Unavailable(_) => Style::default().fg(Color::DarkGray),
            };
            lines.push(command_palette_line(
                marker,
                action.label(),
                action.shortcut(),
                layout.list_width,
                style,
                palette.is_selected(index),
            ));
        }
        frame.render_widget(Paragraph::new(Text::from(lines)), layout.list_area);

        if let (Some(scrollbar), Some(gutter)) = (scrollbar, layout.scrollbar_gutter) {
            let scrollbar_lines = (0..gutter.height)
                .map(|row| Line::raw(scrollbar.symbol_at(row)))
                .collect::<Vec<_>>();
            frame.render_widget(
                Paragraph::new(Text::from(scrollbar_lines)),
                Rect::new(gutter.x, gutter.y, 1, gutter.height),
            );
        }
    }
    let status = match palette
        .selected_action()
        .map(|action| action.availability(app, workspace_available))
    {
        Some(FrontendActionAvailability::Unavailable(reason)) => {
            format!("  Unavailable: {reason}")
        }
        Some(FrontendActionAvailability::Available) | None => String::new(),
    };
    frame.render_widget(
        Paragraph::new(Line::styled(
            fit_command_palette_row(&status, usize::from(layout.status_area.width)),
            Style::default().fg(Color::DarkGray),
        )),
        layout.status_area,
    );
    frame.render_widget(
        Paragraph::new(fit_command_palette_row(
            "[↑↓] Select   [Enter] Run   [Esc] Cancel",
            usize::from(layout.help_area.width),
        )),
        layout.help_area,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContestOpenPurpose {
    Open,
    Switch,
}

pub(super) fn render_contest_open_modal(
    frame: &mut Frame,
    modal: &SwitchContestModal,
    purpose: ContestOpenPurpose,
) {
    let frame_area = frame.area();
    let width = frame_area.width.min(76);
    let height = frame_area.height.min(16);
    let area = Rect::new(
        frame_area.x + frame_area.width.saturating_sub(width) / 2,
        frame_area.y + frame_area.height.saturating_sub(height) / 2,
        width,
        height,
    );

    let destination = modal
        .destination
        .as_deref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "-".to_string());
    let mut lines = vec![
        Line::raw("Contest:"),
        Line::from(vec![Span::raw("> "), Span::raw(modal.contest_id.clone())]),
        Line::raw(""),
        Line::raw("Destination:"),
        Line::raw(format!("  {destination}")),
    ];

    match modal.state {
        SwitchContestModalState::Input => {
            if modal.target == Some(super::ContestSwitchTarget::Missing) {
                lines.push(Line::raw(""));
                lines.push(Line::raw("Contest does not exist."));
            } else if modal.target == Some(super::ContestSwitchTarget::RepairRequired) {
                lines.push(Line::raw(""));
                lines.push(Line::raw("Contest data requires repair."));
            }
            if let Some(error) = modal.error.as_deref() {
                lines.push(Line::styled(
                    error.to_string(),
                    Style::default().fg(Color::Red),
                ));
            }
            lines.push(Line::raw(""));
            let action = match (purpose, modal.target) {
                (ContestOpenPurpose::Open, Some(super::ContestSwitchTarget::Missing)) => {
                    "[Enter] Create & Open   [Esc] Cancel"
                }
                (ContestOpenPurpose::Open, Some(super::ContestSwitchTarget::RepairRequired)) => {
                    "[Enter] Repair & Open   [Esc] Cancel"
                }
                (ContestOpenPurpose::Open, Some(super::ContestSwitchTarget::Existing)) => {
                    "[Enter] Open   [Esc] Cancel"
                }
                (ContestOpenPurpose::Switch, Some(super::ContestSwitchTarget::Missing)) => {
                    "[Enter] Create & Switch   [Esc] Cancel"
                }
                (ContestOpenPurpose::Switch, Some(super::ContestSwitchTarget::RepairRequired)) => {
                    "[Enter] Repair & Switch   [Esc] Cancel"
                }
                (ContestOpenPurpose::Switch, Some(super::ContestSwitchTarget::Existing)) => {
                    "[Enter] Switch   [Esc] Cancel"
                }
                (_, None) => "[Esc] Cancel",
            };
            lines.push(Line::raw(action));
        }
        SwitchContestModalState::Opening
        | SwitchContestModalState::Creating
        | SwitchContestModalState::Repairing => {
            let (verb, noun) = match modal.state {
                SwitchContestModalState::Opening => ("Opening", "Open"),
                SwitchContestModalState::Repairing => ("Repairing", "Repair"),
                SwitchContestModalState::Creating => ("Creating", "Creation"),
                SwitchContestModalState::Input | SwitchContestModalState::Failed => unreachable!(),
            };
            lines.push(Line::raw(""));
            lines.push(Line::raw(format!("{verb} {}", modal.contest_id)));
            append_recent_contest_progress(
                &mut lines,
                &modal.progress,
                5,
                usize::from(width.saturating_sub(2)),
            );
            lines.push(Line::raw(""));
            lines.push(Line::raw(format!(
                "{noun} is running and cannot be cancelled."
            )));
        }
        SwitchContestModalState::Failed => {
            lines.push(Line::raw(""));
            let failure = match (purpose, modal.mutation) {
                (ContestOpenPurpose::Open, Some(super::ContestSwitchMutation::Open)) => {
                    "Open failed:"
                }
                (ContestOpenPurpose::Open, Some(super::ContestSwitchMutation::Repair)) => {
                    "Repair & Open failed:"
                }
                (ContestOpenPurpose::Open, Some(super::ContestSwitchMutation::Create)) => {
                    "Create & Open failed:"
                }
                (ContestOpenPurpose::Open, None) => "Open failed:",
                (ContestOpenPurpose::Switch, Some(super::ContestSwitchMutation::Open)) => {
                    "Switch failed:"
                }
                (ContestOpenPurpose::Switch, Some(super::ContestSwitchMutation::Repair)) => {
                    "Repair & Switch failed:"
                }
                (ContestOpenPurpose::Switch, _) => "Create & Switch failed:",
            };
            lines.push(Line::styled(failure, Style::default().fg(Color::Red)));
            if let Some(error) = modal.error.as_deref() {
                lines.push(Line::styled(
                    error.to_string(),
                    Style::default().fg(Color::Red),
                ));
            }
            lines.push(Line::raw(""));
            lines.push(Line::raw("[Enter] Retry   [Esc] Dismiss"));
        }
    }
    let text = Text::from(lines);
    let title = match purpose {
        ContestOpenPurpose::Open => " Open Contest ",
        ContestOpenPurpose::Switch => " Switch Contest ",
    };
    let modal = Paragraph::new(text)
        .block(Block::default().title(title).borders(Borders::ALL))
        .wrap(Wrap { trim: false });

    frame.render_widget(Clear, area);
    frame.render_widget(modal, area);
}

fn append_recent_contest_progress(
    lines: &mut Vec<Line<'static>>,
    progress: &[super::ContestOperationProgress],
    capacity: usize,
    width: usize,
) {
    lines.extend(
        progress
            .iter()
            .rev()
            .take(capacity)
            .rev()
            .map(|progress| Line::raw(fit_command_palette_row(&progress.display_line(), width))),
    );
}

fn render_refresh_contest_modal(frame: &mut Frame, modal: &RefreshContestModal) {
    let frame_area = frame.area();
    let width = frame_area.width.min(76);
    let height = frame_area.height.min(14);
    let area = Rect::new(
        frame_area
            .x
            .saturating_add(frame_area.width.saturating_sub(width) / 2),
        frame_area
            .y
            .saturating_add(frame_area.height.saturating_sub(height) / 2),
        width,
        height,
    );
    let line_width = usize::from(width.saturating_sub(2));
    let mut lines = vec![Line::raw(fit_command_palette_row(
        &format!("Contest: {}", modal.contest_id),
        line_width,
    ))];

    match modal.state {
        RefreshContestModalState::Running => {
            lines.push(Line::raw(""));
            append_recent_contest_progress(&mut lines, &modal.progress, 7, line_width);
            lines.push(Line::raw(""));
            lines.push(Line::raw(fit_command_palette_row(
                "Refresh is running and cannot be cancelled.",
                line_width,
            )));
        }
        RefreshContestModalState::Failed => {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Refresh failed:",
                Style::default().fg(Color::Red),
            ));
            if let Some(error) = modal.error.as_deref() {
                lines.push(Line::styled(
                    fit_command_palette_row(error, line_width),
                    Style::default().fg(Color::Red),
                ));
            }
            lines.push(Line::raw(""));
            lines.push(Line::raw(fit_command_palette_row(
                "[Enter] Retry   [Esc] Close",
                line_width,
            )));
        }
    }

    let paragraph = Paragraph::new(Text::from(lines))
        .block(
            Block::default()
                .title(" Refresh Contest ")
                .borders(Borders::ALL),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(Clear, area);
    frame.render_widget(paragraph, area);
}

fn language_label(language: Language) -> &'static str {
    match language {
        Language::Cpp => "C++",
        Language::Python => "Python",
    }
}

fn run_summary(problem: &ProblemState) -> String {
    if problem.detail_mode == DetailMode::Stress {
        if problem.stress.phase != StressPhase::Idle {
            return stress_summary(problem);
        }
        if let Some(summary) = stress_setup_summary(problem) {
            return summary;
        }
    }

    let run = &problem.run;

    let summary = match run.phase {
        RunPhase::Idle => "Idle".to_string(),
        RunPhase::Queued => "Queued".to_string(),
        RunPhase::Compiling => "Compiling...".to_string(),
        RunPhase::Running => "Running...".to_string(),
        RunPhase::Finished if run.warning.is_some() => {
            format!(
                "{}/{} AC · Stress unverified",
                run.accepted, run.total_cases
            )
        }
        RunPhase::Finished => format!("{}/{} AC", run.accepted, run.total_cases),
        RunPhase::CompileError => "CE".to_string(),
        RunPhase::CompileTimedOut => "Compile TLE".to_string(),
        RunPhase::NoSamples if run.warning.is_some() => {
            "No Samples · Stress unverified".to_string()
        }
        RunPhase::NoSamples => "No Samples".to_string(),
        RunPhase::Cancelled => "Cancelled".to_string(),
        RunPhase::Failed => "Failed".to_string(),
    };
    // An attempt of another file (still running after a switch, or restored with nothing
    // selected) names that file before its state, so a narrow header keeps it.
    match problem.other_source(run.source.as_ref()) {
        Some(file) if run.phase != RunPhase::Idle => format!("{file}: {summary}"),
        _ => summary,
    }
}

fn skipped_stress_with_no_failed_cases(problem: &ProblemState) -> bool {
    let run = &problem.run;
    run.warning.is_some()
        && (run.phase == RunPhase::NoSamples
            || (run.phase == RunPhase::Finished
                && run.total_cases > 0
                && run.accepted == run.total_cases))
}

fn stress_setup_summary(problem: &ProblemState) -> Option<String> {
    match &problem.stress_setup {
        StressSetupState::None => None,
        StressSetupState::Required { .. } => Some("STRESS Setup required".to_string()),
        StressSetupState::Initialized => Some("STRESS Initialized".to_string()),
        StressSetupState::Error { .. } => Some("STRESS Setup error".to_string()),
    }
}

fn stress_summary(problem: &ProblemState) -> String {
    let stress = &problem.stress;

    let state = match stress.phase {
        StressPhase::Idle => return "Idle".to_string(),
        StressPhase::Queued => "Queued".to_string(),
        StressPhase::Compiling => "Compiling...".to_string(),
        StressPhase::Running => format!("{}...", stress.passed),
        StressPhase::Failed => stress
            .failure
            .as_ref()
            .map(|failure| failure.kind.as_str().to_string())
            .unwrap_or_else(|| "Failed".to_string()),
        StressPhase::Finished => format!("{} passed", stress.passed),
        StressPhase::Cancelled => "Cancelled".to_string(),
        StressPhase::Error => "Error".to_string(),
    };
    match problem.other_source(stress.source.as_ref()) {
        Some(file) => format!("STRESS {file}: {state}"),
        None => format!("STRESS {state}"),
    }
}

fn summary_style(problem: Option<&ProblemState>) -> Style {
    let Some(problem) = problem else {
        return Style::default();
    };

    if problem.detail_mode == DetailMode::Stress {
        if problem.stress.phase != StressPhase::Idle {
            return match problem.stress.phase {
                StressPhase::Failed | StressPhase::Error => Style::default().fg(Color::Red),
                StressPhase::Queued | StressPhase::Compiling | StressPhase::Running => {
                    Style::default().fg(Color::Yellow)
                }
                StressPhase::Finished => Style::default().fg(Color::Green),
                StressPhase::Idle | StressPhase::Cancelled => Style::default().fg(Color::DarkGray),
            };
        }
        let setup_style = match &problem.stress_setup {
            StressSetupState::None => None,
            StressSetupState::Required { .. } => Some(Style::default().fg(Color::Yellow)),
            StressSetupState::Initialized => Some(Style::default().fg(Color::Green)),
            StressSetupState::Error { .. } => Some(Style::default().fg(Color::Red)),
        };
        if let Some(style) = setup_style {
            return style;
        }
    }

    if skipped_stress_with_no_failed_cases(problem) {
        return Style::default().fg(Color::Yellow);
    }

    match problem.run.phase {
        RunPhase::Finished
            if problem.run.total_cases > 0 && problem.run.accepted == problem.run.total_cases =>
        {
            Style::default().fg(Color::Green)
        }

        RunPhase::Finished
        | RunPhase::CompileError
        | RunPhase::CompileTimedOut
        | RunPhase::Failed => Style::default().fg(Color::Red),

        RunPhase::Queued | RunPhase::Compiling | RunPhase::Running => {
            Style::default().fg(Color::Yellow)
        }

        RunPhase::Idle | RunPhase::NoSamples | RunPhase::Cancelled => {
            Style::default().fg(Color::DarkGray)
        }
    }
}

fn problem_status_line(
    app: &WatchApp,
    submission_view: Option<&SubmissionViewState>,
) -> Line<'static> {
    match app.side_pane_mode() {
        SidePaneMode::Samples => sample_problem_status_line(app),
        SidePaneMode::Submissions => submission_problem_status_line(app, submission_view),
    }
}

fn debug_status(app: &WatchApp) -> &'static str {
    let setting = app.debug_enabled();
    if !app.saved_view_enabled {
        return if setting { "DEBUG ON" } else { "DEBUG OFF" };
    }
    let result = app.current_problem().and_then(|problem| {
        (problem.run.id.is_some() && problem.run.language() == Some(Language::Cpp))
            .then_some(problem.run.debug)
    });
    // The setting comes first: a narrow terminal cuts the header from the right.
    match (setting, result) {
        (true, Some(false)) => "DEBUG ON (result: OFF)",
        (false, Some(true)) => "DEBUG OFF (result: ON)",
        (true, _) => "DEBUG ON",
        (false, _) => "DEBUG OFF",
    }
}

fn sample_problem_status_line(app: &WatchApp) -> Line<'static> {
    let selected = app.current_problem().map(|problem| problem.index.as_str());

    let mut spans = Vec::new();

    for (index, problem) in app.problems().iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("   "));
        }

        let symbol = problem_symbol(problem);

        let mut style = problem_style(problem);

        if selected == Some(problem.index.as_str()) {
            style = style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        }

        spans.push(Span::styled(format!("{} {}", problem.index, symbol), style));
    }

    Line::from(spans)
}

fn submission_problem_status_line(
    app: &WatchApp,
    submission_view: Option<&SubmissionViewState>,
) -> Line<'static> {
    let selected = app.selected_problem();
    let mut spans = vec![Span::styled(
        "SUB │ ",
        Style::default().add_modifier(Modifier::BOLD),
    )];

    for (index, problem) in app.problems().iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("   "));
        }
        let state = submission_view
            .and_then(|view| view.problems.get(index))
            .copied()
            .flatten()
            .and_then(SubmissionDisplayState::effective);
        let tone = state
            .and_then(|state| state.status_segments().first().map(|segment| segment.tone))
            .unwrap_or(SubmissionTone::None);
        let mut problem_style = submission_tone_style(tone);
        if selected == Some(index) {
            problem_style = problem_style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        }
        spans.push(Span::styled(problem.index.clone(), problem_style));
    }

    Line::from(spans)
}

fn submission_status_spans(state: UserVisibleSubmissionState) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (index, segment) in state.status_segments().into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            segment.label,
            submission_tone_style(segment.tone),
        ));
    }
    spans
}

fn padded_submission_status_line(
    prefix: &str,
    state: UserVisibleSubmissionState,
    width: usize,
) -> Line<'static> {
    let mut spans = vec![Span::raw(prefix.to_string())];
    spans.extend(submission_status_spans(state));
    fit_styled_row(spans, width)
}

const fn submission_tone_color(tone: SubmissionTone) -> Color {
    match tone {
        SubmissionTone::None => Color::DarkGray,
        SubmissionTone::Active => Color::Yellow,
        SubmissionTone::Waiting | SubmissionTone::Warning => Color::Yellow,
        SubmissionTone::Success => Color::Green,
        SubmissionTone::Failure | SubmissionTone::Uncertain => Color::Red,
    }
}

fn submission_tone_style(tone: SubmissionTone) -> Style {
    Style::default().fg(submission_tone_color(tone))
}

fn submissions_content(
    submission_view: Option<&SubmissionViewState>,
    contest_id: &str,
    body: Rect,
) -> Text<'static> {
    let width = usize::from(body.width.saturating_sub(1));
    let height = usize::from(body.height);
    let Some(view) = submission_view else {
        return Text::from(Line::styled(
            "No submissions",
            submission_tone_style(SubmissionTone::None),
        ));
    };
    let lines = view
        .history
        .iter()
        .rev()
        .filter(|entry| entry.key.contest_id == contest_id)
        .take(height)
        .filter_map(|entry| submission_history_line(entry, width))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        Text::from(Line::styled(
            "No submissions",
            submission_tone_style(SubmissionTone::None),
        ))
    } else {
        Text::from(lines)
    }
}

fn submission_history_line(entry: &SubmissionHistoryEntry, width: usize) -> Option<Line<'static>> {
    let state = entry.state.effective()?;
    let mut spans = vec![
        Span::styled(
            entry.problem_index.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
    ];
    spans.extend(submission_status_spans(state));
    Some(fit_styled_row(spans, width))
}

fn problem_symbol(problem: &ProblemState) -> &'static str {
    match &problem.stress_setup {
        StressSetupState::Required { .. } | StressSetupState::Error { .. } => return "!",
        StressSetupState::None | StressSetupState::Initialized => {}
    }

    if problem.detail_mode == DetailMode::Stress && problem.stress.phase != StressPhase::Idle {
        return match problem.stress.phase {
            StressPhase::Queued | StressPhase::Compiling | StressPhase::Running => "…",
            StressPhase::Failed | StressPhase::Error => "✗",
            StressPhase::Finished => "✓",
            StressPhase::Idle | StressPhase::Cancelled => "·",
        };
    }

    let run = &problem.run;

    if skipped_stress_with_no_failed_cases(problem) {
        return "!";
    }

    match run.phase {
        RunPhase::Idle | RunPhase::Cancelled => "·",
        RunPhase::Queued | RunPhase::Compiling | RunPhase::Running => "…",
        RunPhase::Finished if run.total_cases > 0 && run.accepted == run.total_cases => "✓",
        RunPhase::Finished
        | RunPhase::CompileError
        | RunPhase::CompileTimedOut
        | RunPhase::Failed => "✗",
        RunPhase::NoSamples => "-",
    }
}

fn problem_style(problem: &ProblemState) -> Style {
    match &problem.stress_setup {
        StressSetupState::Required { .. } => return Style::default().fg(Color::Yellow),
        StressSetupState::Error { .. } => return Style::default().fg(Color::Red),
        StressSetupState::None | StressSetupState::Initialized => {}
    }

    if problem.detail_mode == DetailMode::Stress && problem.stress.phase != StressPhase::Idle {
        return match problem.stress.phase {
            StressPhase::Failed | StressPhase::Error => Style::default().fg(Color::Red),
            StressPhase::Queued | StressPhase::Compiling | StressPhase::Running => {
                Style::default().fg(Color::Yellow)
            }
            StressPhase::Finished => Style::default().fg(Color::Green),
            StressPhase::Idle | StressPhase::Cancelled => Style::default().fg(Color::DarkGray),
        };
    }

    if skipped_stress_with_no_failed_cases(problem) {
        return Style::default().fg(Color::Yellow);
    }

    match problem.run.phase {
        RunPhase::Finished
            if problem.run.total_cases > 0 && problem.run.accepted == problem.run.total_cases =>
        {
            Style::default().fg(Color::Green)
        }

        RunPhase::Finished
        | RunPhase::CompileError
        | RunPhase::CompileTimedOut
        | RunPhase::Failed => Style::default().fg(Color::Red),

        RunPhase::Queued | RunPhase::Compiling | RunPhase::Running => {
            Style::default().fg(Color::Yellow)
        }

        RunPhase::Idle | RunPhase::NoSamples | RunPhase::Cancelled => {
            Style::default().fg(Color::DarkGray)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleRow {
    Sample { flat_index: usize, number: usize },
    Blank,
    StressHeader,
    Stress { flat_index: usize },
    UserInputsHeader,
    UserInput { id: u64, number: usize, dirty: bool },
    Draft,
    UserInputError,
}

impl SampleRow {
    fn selection(self) -> Option<CaseSelection> {
        match self {
            Self::Sample { flat_index, .. } | Self::Stress { flat_index } => {
                Some(CaseSelection::Test(flat_index))
            }
            Self::UserInput { id, .. } => {
                Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)))
            }
            Self::Draft => Some(CaseSelection::UserInput(UserInputSelection::Draft)),
            Self::Blank | Self::StressHeader | Self::UserInputsHeader | Self::UserInputError => {
                None
            }
        }
    }
}

fn sample_rows(problem: &ProblemState) -> Vec<SampleRow> {
    let mut rows = (0..problem.sample_cases)
        .map(|index| SampleRow::Sample {
            flat_index: index,
            number: index + 1,
        })
        .collect::<Vec<_>>();

    if problem.saved_stress_case.is_some() {
        if !rows.is_empty() {
            rows.push(SampleRow::Blank);
        }
        rows.push(SampleRow::StressHeader);
        rows.push(SampleRow::Stress {
            flat_index: problem.sample_cases,
        });
    }

    match &problem.user_inputs {
        super::app::UserInputState::Ready(ready) => {
            let dirty_target = ready
                .edit()
                .filter(|_| ready.edit_is_dirty() == Some(true))
                .map(|edit| edit.target());
            let has_draft = ready
                .edit()
                .is_some_and(|edit| edit.target() == UserInputEditTarget::Draft);
            if !ready.persisted().is_empty() || has_draft {
                if !rows.is_empty() {
                    rows.push(SampleRow::Blank);
                }
                rows.push(SampleRow::UserInputsHeader);
                rows.extend(
                    ready
                        .persisted()
                        .iter()
                        .enumerate()
                        .map(|(position, input)| SampleRow::UserInput {
                            id: input.id,
                            number: position.saturating_add(1),
                            dirty: dirty_target == Some(UserInputEditTarget::Persisted(input.id)),
                        }),
                );
                if has_draft {
                    rows.push(SampleRow::Draft);
                }
            }
        }
        super::app::UserInputState::Error { .. } => {
            if !rows.is_empty() {
                rows.push(SampleRow::Blank);
            }
            rows.push(SampleRow::UserInputsHeader);
            rows.push(SampleRow::UserInputError);
        }
    }

    rows
}

#[cfg(test)]
fn samples_text(app: &WatchApp, height: u16) -> Text<'static> {
    let has_sample_heading = app
        .current_problem()
        .is_some_and(|problem| problem.sample_cases > 0);
    let heading_height = if has_sample_heading { 2 } else { 0 };
    let mut lines = if has_sample_heading {
        vec![
            Line::styled("Samples", Style::default().add_modifier(Modifier::BOLD)),
            Line::from(""),
        ]
    } else {
        Vec::new()
    };
    lines.extend(
        samples_content(
            app,
            Rect::new(
                0,
                heading_height.min(height),
                SIDE_PANE_WIDTH - 1,
                height.saturating_sub(heading_height),
            ),
        )
        .0
        .lines,
    );
    Text::from(lines)
}

fn samples_content(app: &WatchApp, body: Rect) -> (Text<'static>, Vec<CasesRowTarget>) {
    let Some(problem) = app.current_problem() else {
        return (Text::default(), Vec::new());
    };
    let mut targets = Vec::new();

    let mut lines = Vec::new();

    let rows = sample_rows(problem);
    let visible = usize::from(body.height).saturating_sub(lines.len());
    let selection = (problem.detail_mode == DetailMode::Samples)
        .then(|| app.case_selection())
        .flatten();
    let selected_row = rows
        .iter()
        .position(|row| row.selection() == selection && row.selection().is_some())
        .unwrap_or(0);
    let range = sample_window(rows.len(), selected_row, visible);
    let debugged = app.debug_view().target_in(app.contest_id(), problem);
    let selected_test = selection.and_then(|selection| match selection {
        CaseSelection::Test(index) => Some(index),
        CaseSelection::UserInput(_) => None,
    });

    for row in &rows[range] {
        let y = body.y.saturating_add(lines.len() as u16);
        match *row {
            SampleRow::Sample { flat_index, number } => {
                let mut line = sample_line(problem, flat_index, number, selected_test);
                if debugged == Some(number) {
                    mark_debugged(&mut line);
                }
                lines.push(line);
            }
            SampleRow::Blank => lines.push(Line::from("")),
            SampleRow::StressHeader => lines.push(Line::styled(
                "Stress",
                Style::default().add_modifier(Modifier::BOLD),
            )),
            SampleRow::Stress { flat_index } => {
                lines.push(sample_line(problem, flat_index, 1, selected_test));
            }
            SampleRow::UserInputsHeader => lines.push(Line::styled(
                "User Inputs",
                Style::default().add_modifier(Modifier::BOLD),
            )),
            SampleRow::UserInput { id, number, dirty } => {
                let mut line = user_input_line(
                    &format!("Input {number}{}", if dirty { " *" } else { "" }),
                    selection == Some(CaseSelection::UserInput(UserInputSelection::Persisted(id))),
                );
                let offset = line.width().saturating_add(2);
                // Reserve the full armed width so a second click never shifts the hitbox.
                // Hide instead of clipping the label or writing into the pane border.
                if app.can_delete_user_input(id) && offset + 4 <= usize::from(body.width) {
                    let armed = problem.user_input_delete_armed == Some(id);
                    targets.push(CasesRowTarget {
                        action: CasesRowAction::DeleteUserInput(id),
                        area: Rect::new(body.x + offset as u16, y, 4, 1),
                        problem: app.selected_problem().unwrap(),
                        revision: app.detail_revision(),
                    });
                    line.spans.push(Span::raw("  "));
                    line.spans.push(Span::styled(
                        if armed { " ×? " } else { " ×  " },
                        Style::default().fg(if armed {
                            Color::Yellow
                        } else {
                            Color::DarkGray
                        }),
                    ));
                }
                lines.push(line);
            }
            SampleRow::Draft => lines.push(user_input_line(
                "Draft *",
                selection == Some(CaseSelection::UserInput(UserInputSelection::Draft)),
            )),
            SampleRow::UserInputError => lines.push(Line::styled(
                "  ! Failed to load",
                Style::default().fg(Color::Red),
            )),
        }
        if let Some(selection) = row.selection() {
            let line_width = lines
                .last()
                .map_or(0, Line::width)
                .min(usize::from(body.width));
            // The label target ends before the Delete padding; targets never overlap.
            let width = targets
                .last()
                .filter(|target| {
                    target.area.y == y
                        && matches!(target.action, CasesRowAction::DeleteUserInput(_))
                })
                .map_or(line_width as u16, |target| target.area.x - body.x - 2);
            if width > 0 {
                targets.push(CasesRowTarget {
                    action: CasesRowAction::Select(selection),
                    area: Rect::new(body.x, y, width, 1),
                    problem: app.selected_problem().unwrap(),
                    revision: app.detail_revision(),
                });
            }
        }
    }

    (Text::from(lines), targets)
}

fn user_input_line(label: &str, selected: bool) -> Line<'static> {
    let marker = if selected { ">" } else { " " };
    let style = if selected {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    Line::styled(format!("{marker} {label}"), style)
}

fn sample_window(total: usize, selected: usize, visible: usize) -> std::ops::Range<usize> {
    if total == 0 || visible == 0 {
        return 0..0;
    }

    let visible = visible.min(total);
    let selected = selected.min(total - 1);

    let mut start = selected.saturating_sub(visible / 2);

    if start + visible > total {
        start = total - visible;
    }

    start..start + visible
}

fn sample_line(
    problem: &ProblemState,
    flat_index: usize,
    number: usize,
    selected: Option<usize>,
) -> Line<'static> {
    let case = problem.run.cases.get(flat_index);

    let (verdict, color) = case
        .and_then(case_verdict)
        .unwrap_or(("·", Color::DarkGray));
    let mut style = Style::default().fg(color);

    let is_selected = selected == Some(flat_index);
    let marker = if is_selected { ">" } else { " " };

    if is_selected {
        style = style.add_modifier(Modifier::BOLD);
    }

    let elapsed = case
        .and_then(|case| case.elapsed)
        .map(compact_elapsed_label)
        .unwrap_or_default();

    let text = if elapsed.is_empty() {
        format!("{marker} {:>2}  {verdict}", number)
    } else {
        format!("{marker} {:>2}  {:<3}  {elapsed}", number, verdict,)
    };

    Line::styled(text, style)
}

/// The verdict of a test that is over, and its colour.
pub(super) fn case_verdict(case: &CaseState) -> Option<(&'static str, Color)> {
    match case.verdict {
        CaseVerdict::Pending => None,
        CaseVerdict::Accepted => Some(("AC", Color::Green)),
        CaseVerdict::WrongAnswer => Some(("WA", Color::Red)),
        CaseVerdict::RuntimeError => Some(("RE", Color::Red)),
        CaseVerdict::TimedOut => Some(("TLE", Color::Red)),
    }
}

/// Puts `▶` behind the cursor of a sample line, where nothing else is.
fn mark_debugged(line: &mut Line<'static>) {
    if let Some(text) = line.spans.first_mut()
        && let Some(rest) = text.content.get(2..)
    {
        text.content = format!("{}▶{rest}", &text.content[..1]).into();
    }
}

pub(super) fn compact_elapsed_label(elapsed: Duration) -> String {
    format!("{:.1}ms", elapsed.as_secs_f64() * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atcoder::submission_tracking::{SubmissionResult, SubmissionStatus, Verdict};
    use crate::language::Language;
    use crate::model::{Contest, Problem};
    use crate::stress::CandidateFailureKind;
    use crate::tui::app::{PersistedUserInputState, UserInputReadyState, UserInputState};
    use crate::tui::detail_layout::{max_scroll, viewport_text, wrap_detail_document};
    use crate::tui::message::{StressEvent, TestEvent};
    use crate::tui::mouse::{PixelCoordinateOrigin, TerminalPixelMetrics};
    use crate::tui::submission::{
        SubmissionDisplayState, SubmissionHistoryEntry, SubmissionKey, TuiSubmissionAttemptState,
        TuiSubmissionState,
    };
    use ratatui::{Terminal, backend::TestBackend};
    use std::fs;
    use std::path::PathBuf;
    use time::{Date, Month, PlainDateTime, Time};

    fn submission_animation_phase(index: u64) -> SubmissionAnimationPhase {
        SubmissionAnimationPhase::from_elapsed(Duration::from_millis(350 * index))
    }

    fn app() -> WatchApp {
        WatchApp::new(
            &Contest {
                contest_id: "abc123".to_string(),
                problems: vec![Problem {
                    index: "A".to_string(),
                    title: "Problem A".to_string(),
                    task_id: "abc123_a".to_string(),
                    url: "https://example.invalid/a".to_string(),
                    sample_count: 1,
                }],
            },
            vec![1],
        )
        .unwrap()
    }

    fn app_with_user_inputs(sample_count: usize, user_inputs: UserInputState) -> WatchApp {
        WatchApp::new_with_session_data(
            &Contest {
                contest_id: "abc123".to_string(),
                problems: vec![Problem {
                    index: "A".to_string(),
                    title: "Problem A".to_string(),
                    task_id: "abc123_a".to_string(),
                    url: "https://example.invalid/a".to_string(),
                    sample_count,
                }],
            },
            vec![sample_count],
            vec![None],
            vec![user_inputs],
        )
        .unwrap()
    }

    fn user_input_detail_app() -> WatchApp {
        app_with_user_inputs(
            0,
            UserInputState::loaded(vec![PersistedUserInputState {
                id: 3,
                content: "user input body".to_string(),
            }]),
        )
    }

    fn render_info(app: &WatchApp, width: u16, height: u16) -> RenderInfo {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut info = RenderInfo::default();
        let mut detail_layout = DetailLayout::default();

        terminal
            .draw(|frame| {
                info = render(frame, app, &mut detail_layout);
            })
            .unwrap();

        info
    }

    fn render_with_pointer_position(
        app: &WatchApp,
        pointer: Option<(u16, u16)>,
        width: u16,
        height: u16,
    ) -> (ratatui::buffer::Buffer, RenderInfo) {
        render_with_pointer_and_animation(app, pointer, None, width, height)
    }

    fn render_with_pointer_and_animation(
        app: &WatchApp,
        pointer: Option<(u16, u16)>,
        animation: Option<DetailFoldAnimationFrame>,
        width: u16,
        height: u16,
    ) -> (ratatui::buffer::Buffer, RenderInfo) {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut info = RenderInfo::default();
        let mut detail_layout = DetailLayout::default();

        terminal
            .draw(|frame| {
                info = render_frontend_with_pointer(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    pointer,
                    animation,
                    false,
                    FrontendOverlays::default(),
                );
            })
            .unwrap();

        (terminal.backend().buffer().clone(), info)
    }

    fn buffer_symbols(buffer: &ratatui::buffer::Buffer) -> String {
        buffer.content().iter().map(|cell| cell.symbol()).collect()
    }

    fn named_source(file: &str) -> crate::tui::app::SourceState {
        crate::tui::app::SourceState::new(
            PathBuf::from(file),
            crate::source_name::SourceName::fixture(&["A"], file),
        )
        .unwrap()
    }

    fn header(app: &WatchApp, width: u16) -> String {
        rendered_buffer_text(app, width, 20)
            .lines()
            .next()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn the_header_labels_an_attempt_of_another_source_with_its_file() {
        let mut app = app();
        assert!(app.source_saved(0, named_source("A.cpp")));
        let samples = app.queue_run(0).unwrap();
        assert!(app.run_started(0, samples.run_id));
        // The selected source's own attempt: unchanged.
        let own = header(&app, 120);
        assert!(own.contains(" │ A.cpp │ C++ │ "), "{own}");
        assert!(own.contains(" │ Compiling... "), "{own}");
        assert!(!own.contains("A.cpp: "), "{own}");

        // Another file opened while A.cpp compiles: selected and running files differ.
        assert!(app.source_opened(0, named_source("A.2.cpp")));
        let switched = header(&app, 120);
        assert!(switched.contains(" │ A.2.cpp │ C++ │ "), "{switched}");
        assert!(switched.contains(" │ A.cpp: Compiling... "), "{switched}");

        // A narrow terminal cuts the state before the file name.
        let narrow = header(&app, 48);
        assert!(narrow.contains("A.cpp:"), "{narrow}");
        assert!(!narrow.contains("Compiling..."), "{narrow}");
    }

    #[test]
    fn the_header_shows_the_debug_setting_and_a_result_that_differs() {
        for ran_with in [false, true] {
            let (ran, now) = if ran_with {
                ("ON", "OFF")
            } else {
                ("OFF", "ON")
            };
            let mut app = app();
            app.saved_view_enabled = true;
            if app.debug_enabled() != ran_with {
                app.toggle_debug();
            }
            assert!(app.source_saved(0, named_source("A.cpp")));

            // No result yet, then one of the same setting: only the setting.
            let same = format!(" │ C++ │ DEBUG {ran} │ ");
            let idle = header(&app, 120);
            assert!(idle.contains(&same), "{idle}");
            let samples = app.queue_run(0).unwrap();
            assert!(app.run_started(0, samples.run_id));
            let matching = header(&app, 120);
            assert!(matching.contains(&same), "{matching}");

            // The setting changes after the run: both values, the setting first.
            app.toggle_debug();
            let differs = header(&app, 120);
            assert!(
                differs.contains(&format!(" │ C++ │ DEBUG {now} (result: {ran}) │ ")),
                "{differs}"
            );
            // A narrow terminal cuts the result, not the setting.
            let narrow = header(&app, 40);
            assert!(narrow.contains(&format!(" │ DEBUG {now} ")), "{narrow}");
            assert!(!narrow.contains(&format!("result: {ran}")), "{narrow}");

            // Without Cross-Contest Watch the header shows only the setting.
            app.saved_view_enabled = false;
            let plain = header(&app, 120);
            assert!(
                plain.contains(&format!(" │ C++ │ DEBUG {now} │ ")),
                "{plain}"
            );
        }
    }

    #[test]
    fn the_header_and_detail_label_a_running_stress_of_another_source() {
        let mut app = app();
        assert!(app.source_opened(0, named_source("A.cpp")));
        let stress = app.queue_stress(0, 1).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Started {
                base_seed: 1,
                case_limit: None,
            }
        ));
        let own = header(&app, 120);
        assert!(own.contains(" │ STRESS 0... "), "{own}");
        assert!(!own.contains("STRESS A.cpp"), "{own}");

        assert!(app.source_opened(0, named_source("A.2.cpp")));
        // The Stress view stays and names the file under test; Stop Stress still applies.
        let switched = header(&app, 120);
        assert!(switched.contains(" │ A.2.cpp │ C++ │ "), "{switched}");
        assert!(switched.contains(" │ STRESS A.cpp: 0... "), "{switched}");
        let detail: String = crate::tui::detail::DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text())
            .collect();
        assert!(detail.contains("source     A.cpp"), "{detail}");
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
    }

    #[test]
    fn a_restored_result_with_nothing_selected_names_its_file() {
        use crate::tui::message::{Message, RunGeneration, TestEvent};
        use crate::tui::run_results::{RunResultRetention, RunResultStore};
        let contest = Contest {
            contest_id: "abc123".to_string(),
            problems: vec![Problem {
                index: "A".to_string(),
                title: "Problem A".to_string(),
                task_id: "abc123_a".to_string(),
                url: "https://example.invalid/a".to_string(),
                sample_count: 1,
            }],
        };
        let generation = RunGeneration::new("abc123");
        let results =
            RunResultStore::default().register(generation.scope(), RunResultRetention::Contest);
        let view = |selected: Option<&str>| {
            let mut app = WatchApp::new_with_run_generation(
                &contest,
                generation.clone(),
                vec![1],
                vec![None],
                vec![UserInputState::loaded(Vec::new())],
            )
            .unwrap();
            if let Some(file) = selected {
                assert!(app.source_saved(0, named_source(file)));
            }
            let (tx, rx) = std::sync::mpsc::channel();
            std::mem::forget(rx);
            app.attach_run_view(results.attach(tx).unwrap()).unwrap();
            app
        };
        let mut first = view(Some("A.cpp"));
        let request = first.queue_run(0).unwrap();
        results.admitted(&request, 1);
        results
            .send(Message::RunStarted {
                run_id: request.run_id,
                target: request.target.clone(),
            })
            .unwrap();
        for event in [
            TestEvent::TestRunStarted { total_cases: 1 },
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
            TestEvent::TestRunFinished {
                accepted: 1,
                total_cases: 1,
            },
        ] {
            results
                .send(Message::RunEvent {
                    run_id: request.run_id,
                    target: request.target.clone(),
                    event,
                })
                .unwrap();
        }
        results
            .send(Message::RunCompleted {
                run_id: request.run_id,
                target: request.target.clone(),
            })
            .unwrap();
        drop(first);

        let restored = view(None);
        let line = header(&restored, 120);
        assert!(line.contains(" │ - │ - │ "), "{line}");
        assert!(line.contains(" │ A.cpp: 1/1 AC "), "{line}");
    }

    #[test]
    fn a_restored_user_input_result_with_nothing_selected_names_its_file() {
        use crate::tui::app::{CaseSelection, PersistedUserInputState, UserInputSelection};
        use crate::tui::message::{
            Message, RunGeneration, RunKind, UserInputRunEvent, UserInputRunResult,
            UserInputRunStatus,
        };
        use crate::tui::run_results::{RunResultRetention, RunResultStore};
        let contest = Contest {
            contest_id: "abc123".to_string(),
            problems: vec![Problem {
                index: "A".to_string(),
                title: "Problem A".to_string(),
                task_id: "abc123_a".to_string(),
                url: "https://example.invalid/a".to_string(),
                sample_count: 1,
            }],
        };
        let generation = RunGeneration::new("abc123");
        let results =
            RunResultStore::default().register(generation.scope(), RunResultRetention::Contest);
        let view = |selected: Option<&str>| {
            let mut app = WatchApp::new_with_run_generation(
                &contest,
                generation.clone(),
                vec![1],
                vec![None],
                vec![UserInputState::loaded(vec![PersistedUserInputState {
                    id: 1,
                    content: "stdin".to_string(),
                }])],
            )
            .unwrap();
            if let Some(file) = selected {
                assert!(app.source_saved(0, named_source(file)));
            }
            let (tx, rx) = std::sync::mpsc::channel();
            std::mem::forget(rx);
            app.attach_run_view(results.attach(tx).unwrap()).unwrap();
            assert!(app.select_case(CaseSelection::UserInput(UserInputSelection::Persisted(1))));
            app
        };
        let detail = |app: &WatchApp| -> String {
            crate::tui::detail::DetailDocument::from_app(app)
                .segments()
                .map(|segment| segment.text())
                .collect()
        };

        let mut first = view(Some("A.py"));
        assert!(first.enqueue_selected_user_input());
        let request = first.take_user_input_run_request().unwrap();
        let RunKind::UserInput(snapshot) = &request.kind else {
            unreachable!()
        };
        results.admitted(&request, 1);
        results
            .send(Message::UserInputRunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                snapshot: snapshot.clone(),
                event: UserInputRunEvent::Finished(UserInputRunResult {
                    status: UserInputRunStatus::Finished,
                    stdout: "output".to_string(),
                    stderr: String::new(),
                    elapsed: Duration::from_millis(1),
                }),
            })
            .unwrap();
        first.apply_execution_updates();
        // The selected source's own result: no label.
        let own = detail(&first);
        assert!(own.contains("Finished"), "{own}");
        assert!(!own.contains("source     "), "{own}");
        drop(first);

        // A rebuilt view with nothing selected restores the result at the same source
        // revision and names the file it ran.
        let restored = view(None);
        let text = detail(&restored);
        assert!(text.contains("Finished"), "{text}");
        assert!(text.contains("source     A.py"), "{text}");
    }

    #[test]
    fn the_header_names_the_selected_source_file() {
        let mut app = app();
        for (file, language) in [
            ("A.2.cpp", "C++"),
            ("A.retry.py", "Python"),
            ("A.cpp", "C++"),
        ] {
            let name = crate::source_name::SourceName::fixture(&["A"], file);
            let source =
                crate::tui::app::SourceState::new(PathBuf::from("contest").join(file), name)
                    .unwrap();
            assert!(app.source_opened(0, source));
            let header = rendered_buffer_text(&app, 120, 20)
                .lines()
                .next()
                .unwrap()
                .to_owned();
            assert!(
                header.contains(&format!(" abc123 │ {file} │ {language} │ ")),
                "{header}"
            );
        }
    }

    fn rendered_buffer_text(app: &WatchApp, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render(frame, app, &mut detail_layout);
            })
            .unwrap();

        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in 0..height {
            for column in 0..width {
                text.push_str(buffer.cell((column, row)).unwrap().symbol());
            }
            text.push('\n');
        }
        text
    }

    fn rendered_frontend_text(
        app: &WatchApp,
        switch_available: bool,
        modal: Option<&SwitchContestModal>,
    ) -> String {
        rendered_frontend_text_with_palette(app, switch_available, modal, None, 100, 20)
    }

    fn rendered_submission_header(state: Option<SubmissionDisplayState>) -> String {
        let app = app();
        let submission_view = state.map(|state| {
            let entry = submission_history_entry(1, "A", state);
            SubmissionViewState {
                problems: vec![Some(state)],
                history: vec![entry],
            }
        });
        let backend = TestBackend::new(160, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    &app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    false,
                    FrontendOverlays {
                        submission_view: submission_view.as_ref(),
                        ..FrontendOverlays::default()
                    },
                );
            })
            .unwrap();
        buffer_row_text(terminal.backend().buffer(), 0, 0, 160)
    }

    fn submission_history_entry(
        generation: u64,
        problem_index: &str,
        state: SubmissionDisplayState,
    ) -> SubmissionHistoryEntry {
        SubmissionHistoryEntry {
            generation,
            key: SubmissionKey::new(
                "abc123",
                format!("abc123_{}", problem_index.to_ascii_lowercase()),
            ),
            problem_index: problem_index.to_string(),
            problem_title: Some(format!("Problem {problem_index}")),
            language_label: "C++".to_string(),
            official_language_label: None,
            started_at: SystemTime::now(),
            submitted_at: None,
            state,
        }
    }

    fn official_timestamp() -> OffsetDateTime {
        let date = Date::from_calendar_date(2026, Month::September, 9).unwrap();
        let time = Time::from_hms(9, 18, 25).unwrap();
        PlainDateTime::new(date, time).assume_offset(UtcOffset::from_hms(9, 0, 0).unwrap())
    }

    fn rendered_frontend_text_with_palette(
        app: &WatchApp,
        switch_available: bool,
        modal: Option<&SwitchContestModal>,
        palette: Option<&CommandPalette>,
        width: u16,
        height: u16,
    ) -> String {
        let buffer = rendered_frontend_buffer_with_palette(
            app,
            switch_available,
            modal,
            palette,
            width,
            height,
        );
        let mut text = String::new();
        for row in 0..height {
            for column in 0..width {
                text.push_str(buffer.cell((column, row)).unwrap().symbol());
            }
            text.push('\n');
        }
        text
    }

    fn rendered_open_source_text(
        app: &WatchApp,
        modal: &OpenSourceModal,
        width: u16,
        height: u16,
    ) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    false,
                    FrontendOverlays {
                        source_modal: Some(modal),
                        ..FrontendOverlays::default()
                    },
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in 0..height {
            for column in 0..width {
                text.push_str(buffer.cell((column, row)).unwrap().symbol());
            }
            text.push('\n');
        }
        text
    }

    fn rendered_submit_text(
        app: &WatchApp,
        modal: &SubmitModal,
        width: u16,
        height: u16,
    ) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    false,
                    FrontendOverlays {
                        submit_modal: Some(modal),
                        ..FrontendOverlays::default()
                    },
                );
            })
            .unwrap();
        buffer_symbols(terminal.backend().buffer())
    }

    fn rendered_editor_target_text(
        app: &WatchApp,
        modal: &OpenTemplateModal,
        width: u16,
        height: u16,
    ) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    false,
                    FrontendOverlays {
                        editor_target_modal: Some(modal),
                        ..FrontendOverlays::default()
                    },
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in 0..height {
            for column in 0..width {
                text.push_str(buffer.cell((column, row)).unwrap().symbol());
            }
            text.push('\n');
        }
        text
    }

    fn rendered_refresh_text(
        app: &WatchApp,
        modal: &RefreshContestModal,
        width: u16,
        height: u16,
    ) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    false,
                    FrontendOverlays {
                        refresh_modal: Some(modal),
                        ..FrontendOverlays::default()
                    },
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for row in 0..height {
            for column in 0..width {
                text.push_str(buffer.cell((column, row)).unwrap().symbol());
            }
            text.push('\n');
        }
        text
    }

    fn rendered_frontend_buffer_with_palette(
        app: &WatchApp,
        switch_available: bool,
        modal: Option<&SwitchContestModal>,
        palette: Option<&CommandPalette>,
        width: u16,
        height: u16,
    ) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    switch_available,
                    FrontendOverlays {
                        switch_modal: modal,
                        refresh_modal: None,
                        source_modal: None,
                        submit_modal: None,
                        submission_view: None,
                        editor_target_modal: None,
                        command_palette: palette,
                        submission_animation_phase: SubmissionAnimationPhase::default(),
                    },
                );
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn rendered_frontend_buffer_with_submission_view(
        app: &WatchApp,
        submission_view: &SubmissionViewState,
        workspace_available: bool,
        width: u16,
        height: u16,
    ) -> ratatui::buffer::Buffer {
        rendered_frontend_buffer_with_submission_view_at_phase(
            app,
            submission_view,
            workspace_available,
            width,
            height,
            SubmissionAnimationPhase::default(),
        )
    }

    fn rendered_frontend_buffer_with_submission_view_at_phase(
        app: &WatchApp,
        submission_view: &SubmissionViewState,
        workspace_available: bool,
        width: u16,
        height: u16,
        submission_animation_phase: SubmissionAnimationPhase,
    ) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut detail_layout = DetailLayout::default();
        terminal
            .draw(|frame| {
                render_frontend_with_mouse_mode(
                    frame,
                    app,
                    &mut detail_layout,
                    MouseMode::Cells,
                    workspace_available,
                    FrontendOverlays {
                        submission_view: Some(submission_view),
                        submission_animation_phase,
                        ..FrontendOverlays::default()
                    },
                );
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn buffer_row_text(buffer: &ratatui::buffer::Buffer, x: u16, y: u16, width: usize) -> String {
        (0..width)
            .map(|offset| {
                buffer
                    .cell((x.saturating_add(offset as u16), y))
                    .unwrap()
                    .symbol()
            })
            .collect()
    }

    fn render_with_layout(
        terminal: &mut Terminal<TestBackend>,
        app: &WatchApp,
        detail_layout: &mut DetailLayout,
    ) -> RenderInfo {
        let mut info = RenderInfo::default();
        terminal
            .draw(|frame| info = render(frame, app, detail_layout))
            .unwrap();
        info
    }

    fn apply_ready_count(layout: &mut DetailLayout, document: &DetailDocument<'_>) {
        layout.stage_analysis_command(document);
        let request = match layout
            .take_analysis_command()
            .expect("expected detail analysis")
        {
            crate::tui::detail_layout::DetailAnalysisCommand::Count(request) => request,
            crate::tui::detail_layout::DetailAnalysisCommand::BuildStructure(request) => {
                let structure = crate::tui::detail_layout::build_document_structure_cancellable(
                    &request.snapshot,
                    || false,
                )
                .unwrap();
                assert!(layout.apply_analysis_result(
                    crate::tui::detail_layout::DetailAnalysisResult::StructureReady(
                        crate::tui::detail_layout::DetailStructureResult {
                            identity: request.identity,
                            structure,
                        },
                    ),
                ));
                layout.stage_analysis_command(document);
                let Some(crate::tui::detail_layout::DetailAnalysisCommand::Count(request)) =
                    layout.take_analysis_command()
                else {
                    panic!("completed structure must stage count");
                };
                request
            }
            _ => panic!("expected staged detail count"),
        };
        let anchor = request.anchor;
        let mut never_cancel = || false;
        let count = request
            .structure
            .count_chunks(
                &request.snapshot,
                request.identity.layout_width,
                anchor,
                &mut never_cancel,
            )
            .unwrap();
        assert!(
            layout.apply_count_result(crate::tui::detail_layout::DetailCountResult {
                identity: request.identity,
                exact_layout_index: count.exact_layout_index,
                anchor,
                anchor_visual_row: count.anchor_visual_row,
                anchor_row_raw_start: count.anchor_row_raw_start,
            })
        );
    }

    fn large_compile_error_app() -> WatchApp {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));

        let mut output = String::new();
        for line in 0..3_000 {
            output.push_str(&format!("compiler-line-{line}\n"));
        }
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::CompileFailed { stderr: output },
        ));
        app
    }

    fn foldable_app(actual: String) -> WatchApp {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_stress(0, 123).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.stress_event(
            0,
            request.run_id,
            StressEvent::Started {
                base_seed: 123,
                case_limit: None,
            },
        ));
        assert!(app.stress_event(
            0,
            request.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 1,
                base_seed: 123,
                seed: 456,
                input: "input body".to_string(),
                expected: "expected body".to_string(),
                actual,
                stderr: "stderr body".to_string(),
                candidate_elapsed: Duration::from_millis(1),
                elapsed: Duration::from_millis(2),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));
        app
    }

    fn finished_sample_app(accepted: bool) -> WatchApp {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        let verdict_recorded = if accepted {
            app.run_event(
                0,
                request.run_id,
                TestEvent::TestCaseAccepted {
                    number: 1,
                    elapsed: Duration::from_millis(1),
                },
            )
        } else {
            app.run_event(
                0,
                request.run_id,
                TestEvent::TestCaseWrongAnswer {
                    number: 1,
                    elapsed: Duration::from_millis(1),
                },
            )
        };
        assert!(verdict_recorded);
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunFinished {
                accepted: usize::from(accepted),
                total_cases: 1,
            },
        ));
        app
    }

    fn semantic_sample_app(debug: bool) -> WatchApp {
        let mut app = app();
        if debug {
            app.toggle_debug();
        }
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert_eq!(request.debug, debug);
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseComparison {
                number: 1,
                input: "sample input\n".to_string(),
                expected: "expected\n".to_string(),
                actual: "actual\n".to_string(),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseStderr {
                number: 1,
                stderr: "stderr\n".to_string(),
            },
        ));
        app
    }

    #[test]
    fn stress_setup_attention_glyphs_and_header_styles_are_distinct() {
        let mut app = app();

        assert!(app.set_stress_setup_required(0, true, true));
        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Setup required");
        assert_eq!(summary_style(Some(problem)).fg, Some(Color::Yellow));
        assert_eq!(problem_symbol(problem), "!");
        assert_eq!(problem_style(problem).fg, Some(Color::Yellow));

        assert!(app.set_stress_setup_error(0, "invalid target".to_string()));
        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Setup error");
        assert_eq!(summary_style(Some(problem)).fg, Some(Color::Red));
        assert_eq!(problem_symbol(problem), "!");
        assert_eq!(problem_style(problem).fg, Some(Color::Red));
    }

    #[test]
    fn stress_setup_attention_glyphs_survive_switching_to_sample_detail() {
        let mut app = app();

        assert!(app.set_stress_setup_required(0, true, true));
        assert!(app.next_case());
        let problem = app.current_problem().unwrap();
        assert_eq!(problem.detail_mode, DetailMode::Samples);
        assert_eq!(problem_symbol(problem), "!");
        assert_eq!(problem_style(problem).fg, Some(Color::Yellow));

        assert!(app.set_stress_setup_error(0, "invalid target".to_string()));
        assert!(app.next_case());
        let problem = app.current_problem().unwrap();
        assert_eq!(problem.detail_mode, DetailMode::Samples);
        assert_eq!(problem_symbol(problem), "!");
        assert_eq!(problem_style(problem).fg, Some(Color::Red));
    }

    #[test]
    fn real_stress_phase_precedes_setup_header_but_not_setup_attention_glyph() {
        let mut app = app();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        assert!(app.queue_stress(0, 123).is_some());
        assert!(app.set_stress_setup_initialized(0));

        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Queued");
        assert_eq!(summary_style(Some(problem)).fg, Some(Color::Yellow));
        assert_eq!(problem_symbol(problem), "…");
        assert_eq!(problem_style(problem).fg, Some(Color::Yellow));

        assert!(app.set_stress_setup_error(0, "invalid target".to_string()));
        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Queued");
        assert_eq!(summary_style(Some(problem)).fg, Some(Color::Yellow));
        assert_eq!(problem_symbol(problem), "!");
        assert_eq!(problem_style(problem).fg, Some(Color::Red));
    }

    #[test]
    fn initialized_without_execution_keeps_the_neutral_problem_glyph() {
        let mut app = app();
        assert!(app.set_stress_setup_initialized(0));

        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Initialized");
        assert_eq!(summary_style(Some(problem)).fg, Some(Color::Green));
        assert_eq!(problem_symbol(problem), "·");
        assert_ne!(problem_symbol(problem), "✓");
        assert_eq!(problem_style(problem).fg, Some(Color::DarkGray));
    }

    #[test]
    fn initialized_preserves_an_existing_wrong_answer_glyph_and_style() {
        let mut app = finished_sample_app(false);
        assert_eq!(problem_symbol(app.current_problem().unwrap()), "✗");
        assert!(app.set_stress_setup_initialized(0));

        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Initialized");
        assert_eq!(problem_symbol(problem), "✗");
        assert_eq!(problem_style(problem).fg, Some(Color::Red));
    }

    #[test]
    fn initialized_preserves_a_real_success_glyph_and_style() {
        let mut app = finished_sample_app(true);
        assert_eq!(problem_symbol(app.current_problem().unwrap()), "✓");
        assert!(app.set_stress_setup_initialized(0));

        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "STRESS Initialized");
        assert_eq!(problem_symbol(problem), "✓");
        assert_eq!(problem_style(problem).fg, Some(Color::Green));
    }

    #[test]
    fn skipped_legacy_stress_case_keeps_the_test_summary_visibly_partial() {
        let mut app = app();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::SavedStressCaseSkipped {
                reason: "legacy v1 runtime-error has no expected.out".to_string(),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunFinished {
                accepted: 1,
                total_cases: 1,
            },
        ));
        let problem = app.current_problem().unwrap();
        assert_eq!(run_summary(problem), "1/1 AC · Stress unverified");
        assert_eq!(summary_style(Some(problem)).fg, Some(Color::Yellow));
        assert_eq!(problem_symbol(problem), "!");
        assert_eq!(problem_style(problem).fg, Some(Color::Yellow));

        let failed_run = app.queue_run(0).unwrap();
        assert!(app.run_started(0, failed_run.run_id));
        assert!(app.run_event(
            0,
            failed_run.run_id,
            TestEvent::SavedStressCaseSkipped {
                reason: "legacy v1 runtime-error has no expected.out".to_string(),
            },
        ));
        assert!(app.run_event(
            0,
            failed_run.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            failed_run.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(app.run_event(
            0,
            failed_run.run_id,
            TestEvent::TestRunFinished {
                accepted: 0,
                total_cases: 1,
            },
        ));
        let failed_problem = app.current_problem().unwrap();
        assert!(run_summary(failed_problem).contains("Stress unverified"));
        assert_eq!(summary_style(Some(failed_problem)).fg, Some(Color::Red));
        assert_eq!(problem_symbol(failed_problem), "✗");
        assert_eq!(problem_style(failed_problem).fg, Some(Color::Red));
        let compact = rendered_buffer_text(&app, 65, 12);
        assert!(compact.contains("WA"), "{compact}");
        let expanded = rendered_buffer_text(&app, 115, 32);
        assert!(expanded.contains("Saved Stress case skipped"), "{expanded}");
    }

    #[test]
    fn footer_hints_follow_action_availability_without_changing_palette_actions() {
        let mut app = app();
        let labels = |app: &WatchApp, workspace_available| {
            footer_hints(app, workspace_available)
                .into_iter()
                .map(|hint| hint.label)
                .collect::<Vec<_>>()
        };
        let initial = labels(&app, false);
        assert!(initial.iter().any(|label| label == COMMANDS_HINT));
        assert!(initial.iter().any(|label| label == "v view"));
        assert!(!initial.iter().any(|label| label == "r rerun"));
        assert!(!initial.iter().any(|label| label == "S stress"));
        assert!(!initial.iter().any(|label| label == "i initialize"));
        assert!(!initial.iter().any(|label| label == "c contest"));

        assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));
        let ready = labels(&app, true);
        assert!(ready.iter().any(|label| label == "r rerun"));
        assert!(ready.iter().any(|label| label == "S stress"));
        assert!(ready.iter().any(|label| label == "c contest"));

        assert!(app.set_stress_setup_required(0, true, true));
        let required = labels(&app, true);
        assert!(!required.iter().any(|label| label == "S stress"));
        assert!(required.iter().any(|label| label == "i initialize"));
        assert!(responsive_footer_hint_text(&app, false, 98).contains("i initialize"));

        assert!(app.set_stress_setup_initialized(0));
        assert!(labels(&app, true).iter().any(|label| label == "S stress"));
        assert!(
            !labels(&app, true)
                .iter()
                .any(|label| label == "i initialize")
        );

        assert!(app.set_stress_setup_error(0, "invalid target".to_string()));
        assert!(
            !labels(&app, true)
                .iter()
                .any(|label| label == "i initialize")
        );

        assert_eq!(FrontendAction::ALL.len(), 15);
    }

    #[test]
    fn responsive_footer_packs_whole_hints_in_priority_order() {
        let mut app = app();
        assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));

        let all = footer_hints(&app, false)
            .into_iter()
            .map(|hint| hint.label)
            .collect::<Vec<_>>();
        for width in 0..=130 {
            let packed = responsive_footer_hint_text(&app, false, width);
            if width < UnicodeWidthStr::width(COMMANDS_HINT) {
                assert_eq!(packed, COMMANDS_HINT);
                continue;
            }
            assert!(UnicodeWidthStr::width(packed.as_str()) <= width);
            let visible = packed
                .split(FOOTER_HINT_GAP)
                .map(str::to_string)
                .collect::<Vec<_>>();
            assert_eq!(visible.as_slice(), &all[..visible.len()]);
        }

        let primary = responsive_footer_hint_text(&app, false, 30);
        assert_eq!(primary, ": commands   t submit   q quit");
        let secondary = responsive_footer_hint_text(&app, false, 48);
        assert!(secondary.ends_with("s pane   v view"));
        assert!(!secondary.contains("r rerun"));
        let navigation = responsive_footer_hint_text(&app, false, 81);
        assert!(navigation.ends_with("↑↓ case   ←→ problem"));
        assert!(!navigation.contains("S stress"));
        let wide = responsive_footer_hint_text(&app, false, 117);
        for hint in ["S stress", "d debug", "D debugger"] {
            assert!(wide.contains(hint));
        }
    }

    #[test]
    fn empty_receipt_preserves_shortcut_and_command_discovery() {
        assert_eq!(
            empty_receipt_line(80).to_string(),
            "No submissions yet │ ? shortcuts │ : commands"
        );
        assert_eq!(
            empty_receipt_line(30).to_string(),
            "? shortcuts │ : commands"
        );
        assert_eq!(empty_receipt_line(8).to_string(), "? │ :");
        assert_eq!(empty_receipt_line(4).to_string(), "? :");
        assert_eq!(empty_receipt_line(2).to_string(), "?");
        assert_eq!(empty_receipt_line(1).to_string(), "?");
        assert_eq!(empty_receipt_line(0).to_string(), "");
        let complete_candidates = [
            "No submissions yet │ ? shortcuts │ : commands",
            "? shortcuts │ : commands",
            "? │ :",
            "? :",
            "?",
            "",
        ];
        for width in 0..=80 {
            let line = empty_receipt_line(width);
            let text = line.to_string();
            assert!(line.width() <= width);
            assert!(complete_candidates.contains(&text.as_str()));
            assert!(!text.contains('…'));
        }
    }

    #[test]
    fn submission_animation_phase_cycles_every_350ms() {
        assert_eq!(
            SUBMISSION_ANIMATION_PHASE_DURATION,
            Duration::from_millis(350)
        );
        assert_eq!(
            (0..=4)
                .map(|index| submission_animation_phase(index).suffix())
                .collect::<Vec<_>>(),
            ["", ".", "..", "...", ""]
        );
        for (millis, expected) in [
            (0, ""),
            (349, ""),
            (350, "."),
            (699, "."),
            (700, ".."),
            (1049, ".."),
            (1050, "..."),
            (1399, "..."),
            (1400, ""),
        ] {
            assert_eq!(
                SubmissionAnimationPhase::from_elapsed(Duration::from_millis(millis)).suffix(),
                expected
            );
        }
    }

    #[test]
    fn submission_animation_selects_every_unfinished_effective_state_only() {
        let current = |status| SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(status)),
            attempt: None,
        };
        let unfinished = [
            SubmissionDisplayState {
                current: None,
                attempt: Some(TuiSubmissionAttemptState::Submitting),
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Accepted),
                attempt: None,
            },
            current(SubmissionStatus::WaitingForJudge),
            current(SubmissionStatus::WaitingForRejudge),
            current(SubmissionStatus::Judging),
            current(SubmissionStatus::JudgingProgress {
                judged: 16,
                total: 77,
                provisional: None,
            }),
            current(SubmissionStatus::JudgingProgress {
                judged: 55,
                total: 72,
                provisional: Some(Verdict::RuntimeError),
            }),
        ];
        for state in unfinished {
            assert!(submission_animation_target(state), "state={state:?}");
        }

        let final_states = [
            SubmissionDisplayState {
                current: None,
                attempt: Some(TuiSubmissionAttemptState::Unknown),
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::TrackingUnavailable),
                attempt: None,
            },
        ];
        for state in final_states {
            assert!(!submission_animation_target(state), "state={state:?}");
        }
        for verdict in [
            Verdict::Accepted,
            Verdict::WrongAnswer,
            Verdict::RuntimeError,
            Verdict::TimeLimitExceeded,
            Verdict::MemoryLimitExceeded,
            Verdict::CompilationError,
            Verdict::InternalError,
            Verdict::QueryLimitExceeded,
            Verdict::OutputLimitExceeded,
        ] {
            let state = current(SubmissionStatus::Finished(SubmissionResult::new(verdict)));
            assert!(!submission_animation_target(state), "verdict={verdict:?}");
        }
    }

    #[test]
    fn receipt_animation_reserves_fixed_geometry_before_optional_metadata() {
        let states = [
            SubmissionDisplayState {
                current: None,
                attempt: Some(TuiSubmissionAttemptState::Submitting),
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::WaitingForJudge,
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::WaitingForRejudge,
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Judging)),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::JudgingProgress {
                        judged: 16,
                        total: 77,
                        provisional: None,
                    },
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::JudgingProgress {
                        judged: 55,
                        total: 72,
                        provisional: Some(Verdict::RuntimeError),
                    },
                )),
                attempt: None,
            },
        ];

        for state in states {
            let mut entry = submission_history_entry(1, "B", state);
            entry.problem_title = Some("A deliberately long receipt problem title".to_string());
            entry.language_label = "C++".to_string();
            entry.official_language_label = Some("C++23 (GCC 15.2.0)".to_string());
            entry.submitted_at = Some(official_timestamp());
            for width in 0..=240 {
                let baseline = submission_receipt_line(
                    "abc123",
                    Some(&entry),
                    width,
                    submission_animation_phase(0),
                );
                for phase_index in 1..=3 {
                    let animated = submission_receipt_line(
                        "abc123",
                        Some(&entry),
                        width,
                        submission_animation_phase(phase_index),
                    );
                    assert_eq!(
                        animated.width(),
                        baseline.width(),
                        "state={state:?} width={width}"
                    );
                    assert_eq!(
                        animated.spans.len(),
                        baseline.spans.len(),
                        "state={state:?} width={width}"
                    );
                    for (before, after) in baseline.spans.iter().zip(&animated.spans) {
                        assert_eq!(
                            UnicodeWidthStr::width(before.content.as_ref()),
                            UnicodeWidthStr::width(after.content.as_ref()),
                            "state={state:?} width={width} before={before:?} after={after:?}"
                        );
                        assert_eq!(before.style, after.style);
                        if before.content != after.content {
                            assert_eq!(before.content, "   ");
                            assert_eq!(
                                after.content,
                                submission_animation_phase(phase_index).padded_suffix()
                            );
                        }
                    }
                    let separator_columns = |line: &Line<'_>| {
                        line.to_string()
                            .char_indices()
                            .filter_map(|(column, character)| (character == '│').then_some(column))
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(separator_columns(&animated), separator_columns(&baseline));
                }
            }
        }
    }

    #[test]
    fn receipt_animation_keeps_provisional_verdict_and_dots_semantically_colored() {
        let state = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::JudgingProgress {
                    judged: 55,
                    total: 72,
                    provisional: Some(Verdict::RuntimeError),
                },
            )),
            attempt: None,
        };
        let entry = submission_history_entry(1, "B", state);
        let line =
            submission_receipt_line("abc123", Some(&entry), 80, submission_animation_phase(3));
        assert!(line.to_string().ends_with("55/72 RE..."));
        let style = |label: &str| {
            line.spans
                .iter()
                .find(|span| span.content == label)
                .unwrap()
                .style
        };
        assert_eq!(style("55/72").fg, Some(Color::Yellow));
        assert_eq!(style("RE").fg, Some(Color::Red));
        assert_eq!(style("...").fg, Some(Color::Yellow));
    }

    #[test]
    fn receipt_animation_narrow_fallback_preserves_problem_and_base_status() {
        let state = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: None,
        };
        let entry = submission_history_entry(1, "B", state);
        for phase_index in 0..4 {
            assert_eq!(
                submission_receipt_line(
                    "abc123",
                    Some(&entry),
                    4,
                    submission_animation_phase(phase_index),
                )
                .to_string(),
                "B│WJ"
            );
        }
        assert_eq!(
            submission_receipt_line("abc123", Some(&entry), 7, submission_animation_phase(3),)
                .to_string(),
            "B│WJ..."
        );
    }

    #[test]
    fn final_receipt_with_metrics_is_identical_in_every_animation_phase() {
        for verdict in [Verdict::Accepted, Verdict::RuntimeError] {
            let state = SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::with_metrics(verdict, Some(234), Some(33_348)),
                ))),
                attempt: None,
            };
            let mut entry = submission_history_entry(1, "B", state);
            entry.official_language_label = Some("C++23 (GCC 15.2.0)".to_string());
            entry.submitted_at = Some(official_timestamp());
            let baseline =
                submission_receipt_line("abc123", Some(&entry), 240, submission_animation_phase(0));
            for phase_index in 1..4 {
                assert_eq!(
                    submission_receipt_line(
                        "abc123",
                        Some(&entry),
                        240,
                        submission_animation_phase(phase_index),
                    ),
                    baseline
                );
            }
            assert!(baseline.to_string().contains("2026-09-09 09:18:25 +0900"));
            assert!(baseline.to_string().contains("C++23 (GCC 15.2.0)"));
            assert!(
                baseline
                    .to_string()
                    .ends_with(&format!("{verdict} │ 234 ms │ 33348 KiB"))
            );
        }
    }

    #[test]
    fn submission_time_formatting_is_fallible_across_system_and_offset_boundaries() {
        let epoch = system_time_to_offset_date_time(std::time::UNIX_EPOCH)
            .expect("the Unix epoch is representable by time");
        assert_eq!(
            submission_time_label_at_offset(epoch, UtcOffset::UTC).as_deref(),
            Some("00:00:00")
        );

        let before_epoch = std::time::UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .expect("one second before the Unix epoch is representable by SystemTime");
        assert_ne!(
            submission_time_label(before_epoch),
            SUBMISSION_TIME_UNAVAILABLE
        );
        let before_epoch = system_time_to_offset_date_time(before_epoch)
            .expect("one second before the Unix epoch is representable by time");
        assert_eq!(
            submission_time_label_at_offset(before_epoch, UtcOffset::UTC).as_deref(),
            Some("23:59:59")
        );

        let beyond_time_range = std::time::UNIX_EPOCH
            .checked_add(Duration::from_secs(253_402_300_800))
            .expect("year 10000 is representable by SystemTime");
        assert_eq!(
            submission_time_label(beyond_time_range),
            SUBMISSION_TIME_UNAVAILABLE
        );

        let maximum = time::PlainDateTime::MAX.assume_utc();
        let positive_offset =
            UtcOffset::from_hms(23, 59, 59).expect("the maximum positive UTC offset is valid");
        assert_eq!(
            submission_time_label_at_offset(maximum, positive_offset),
            None
        );

        let normal = submission_time_label(SystemTime::now());
        assert_ne!(normal, SUBMISSION_TIME_UNAVAILABLE);
        assert_eq!(normal.len(), SUBMISSION_TIME_UNAVAILABLE.len());
        assert_eq!(normal.as_bytes()[2], b':');
        assert_eq!(normal.as_bytes()[5], b':');
    }

    #[test]
    fn submission_offset_formatting_is_checked_and_always_four_digits() {
        for (offset, expected) in [
            (UtcOffset::from_hms(9, 0, 0).unwrap(), "+0900"),
            (UtcOffset::from_hms(-5, -30, 0).unwrap(), "-0530"),
            (UtcOffset::UTC, "+0000"),
        ] {
            assert_eq!(submission_offset_label(offset).as_deref(), Some(expected));
        }
        assert_eq!(
            submission_offset_label(UtcOffset::from_hms(9, 0, 1).unwrap()),
            None
        );
    }

    #[test]
    fn receipt_uses_field_level_responsiveness_and_cross_contest_fallback() {
        let accepted = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                SubmissionResult::with_metrics(Verdict::Accepted, Some(31), Some(33_348)),
            ))),
            attempt: None,
        };
        let mut entry = submission_history_entry(1, "B", accepted);
        entry.problem_title = Some("Demo Problem B".to_string());
        entry.language_label = "C++".to_string();
        entry.official_language_label = Some("C++23 (GCC 15.2.0)".to_string());
        let date = Date::from_calendar_date(2026, Month::September, 9).unwrap();
        let time = Time::from_hms(12, 20, 31).unwrap();
        entry.submitted_at = Some(
            PlainDateTime::new(date, time).assume_offset(UtcOffset::from_hms(9, 0, 0).unwrap()),
        );

        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                92,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "2026-09-09 12:20:31 +0900 │ B - Demo Problem B │ C++23 (GCC 15.2.0) │ AC │ 31 ms │ 33348 KiB"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                86,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "2026-09-09 12:20:31 │ B - Demo Problem B │ C++23 (GCC 15.2.0) │ AC │ 31 ms │ 33348 KiB"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                75,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "12:20:31 │ B - Demo Problem B │ C++23 (GCC 15.2.0) │ AC │ 31 ms │ 33348 KiB"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                74,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "12:20:31 │ B - Demo Problem B │ C++ │ AC │ 31 ms │ 33348 KiB"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                60,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "12:20:31 │ B - Demo Problem B │ C++ │ AC │ 31 ms │ 33348 KiB"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                54,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "12:20:31 │ B - Demo Problem B │ AC │ 31 ms │ 33348 KiB"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                42,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "12:20:31 │ B - Demo Problem B │ AC │ 31 ms"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                34,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "12:20:31 │ B - Demo Problem B │ AC"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                23,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "B - Demo Problem B │ AC"
        );

        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                6,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "B │ AC"
        );
        assert_eq!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                5,
                SubmissionAnimationPhase::default(),
            )
            .to_string(),
            "B│AC"
        );

        entry.key = SubmissionKey::new("abc474", "abc474_b");
        entry.problem_title = None;
        entry.submitted_at = None;
        assert!(
            submission_receipt_line(
                "abc123",
                Some(&entry),
                40,
                SubmissionAnimationPhase::default(),
            )
            .to_string()
            .contains("abc474/B")
        );
    }

    #[test]
    fn receipt_prefers_official_wall_clock_and_falls_back_to_local_start() {
        let state = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: None,
        };
        let mut entry = submission_history_entry(1, "B", state);
        let local_short = submission_time_label(entry.started_at);
        assert_eq!(submission_datetime_labels(&entry).0, local_short);

        entry.submitted_at = Some(official_timestamp());
        assert_eq!(
            submission_datetime_labels(&entry),
            (
                "09:18:25".to_string(),
                Some("2026-09-09 09:18:25".to_string()),
                Some("2026-09-09 09:18:25 +0900".to_string())
            )
        );
        let rendered = submission_receipt_line(
            "abc123",
            Some(&entry),
            100,
            SubmissionAnimationPhase::default(),
        )
        .to_string();
        assert!(rendered.starts_with("2026-09-09 09:18:25 +0900 │ "));
    }

    #[test]
    fn receipt_reuses_multicolor_status_and_attempt_precedence() {
        let progress = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::JudgingProgress {
                    judged: 7,
                    total: 15,
                    provisional: Some(Verdict::RuntimeError),
                },
            )),
            attempt: None,
        };
        let entry = submission_history_entry(1, "C", progress);
        let line = submission_receipt_line(
            "abc123",
            Some(&entry),
            32,
            SubmissionAnimationPhase::default(),
        );
        assert!(line.to_string().ends_with(" │ 7/15 RE   "));
        let style = |label: &str| {
            line.spans
                .iter()
                .find(|span| span.content == label)
                .unwrap()
                .style
        };
        assert_eq!(style("7/15").fg, Some(Color::Yellow));
        assert_eq!(style("RE").fg, Some(Color::Red));
        assert_eq!(style("C - Problem C").fg, Some(Color::White));

        let accepted = TuiSubmissionState::Status(SubmissionStatus::Finished(
            SubmissionResult::new(Verdict::Accepted),
        ));
        for (attempt, expected) in [
            (TuiSubmissionAttemptState::Submitting, "Submitting"),
            (TuiSubmissionAttemptState::Unknown, "Unknown"),
        ] {
            let entry = SubmissionHistoryEntry {
                state: SubmissionDisplayState {
                    current: Some(accepted),
                    attempt: Some(attempt),
                },
                ..submission_history_entry(2, "B", progress)
            };
            let line = submission_receipt_line(
                "abc123",
                Some(&entry),
                28,
                SubmissionAnimationPhase::default(),
            );
            let expected = match attempt {
                TuiSubmissionAttemptState::Submitting => format!("{expected}   "),
                TuiSubmissionAttemptState::Unknown => expected.to_string(),
            };
            assert!(line.to_string().ends_with(&format!(" │ {expected}")));
            assert!(!line.to_string().contains("AC"));
        }
    }

    #[test]
    fn receipt_problem_is_white_for_every_semantic_status() {
        let states = [
            SubmissionDisplayState {
                current: None,
                attempt: Some(TuiSubmissionAttemptState::Submitting),
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::WaitingForJudge,
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::JudgingProgress {
                        judged: 55,
                        total: 72,
                        provisional: Some(Verdict::RuntimeError),
                    },
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::Accepted),
                ))),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::WrongAnswer),
                ))),
                attempt: None,
            },
            SubmissionDisplayState {
                current: None,
                attempt: Some(TuiSubmissionAttemptState::Unknown),
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::TrackingUnavailable),
                attempt: None,
            },
        ];

        for state in states {
            let entry = submission_history_entry(1, "B", state);
            let line = submission_receipt_line(
                "abc123",
                Some(&entry),
                120,
                SubmissionAnimationPhase::default(),
            );
            let problem = line
                .spans
                .iter()
                .find(|span| span.content == "B - Problem B")
                .expect("wide receipts must retain the complete problem field");
            assert_eq!(problem.style.fg, Some(Color::White), "state={state:?}");
        }
    }

    #[test]
    fn side_pane_history_keeps_compact_status_without_metrics() {
        let state = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                SubmissionResult::with_metrics(Verdict::Accepted, Some(234), Some(33_348)),
            ))),
            attempt: None,
        };
        let mut entry = submission_history_entry(1, "B", state);
        entry.official_language_label = Some("C++23 (GCC 15.2.0)".to_string());
        let line = submission_history_line(&entry, 40).unwrap().to_string();
        assert_eq!(line.trim_end(), "B  AC");
        assert!(!line.contains("ms"));
        assert!(!line.contains("KiB"));
        assert!(!line.contains("GCC"));
    }

    #[test]
    fn receipt_clips_unicode_problem_without_separator_garbage() {
        let mut entry = submission_history_entry(
            1,
            "E",
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::Accepted),
                ))),
                attempt: None,
            },
        );
        entry.problem_title = Some("日本語👩‍💻問題e\u{301}の長いタイトル".to_string());
        for width in 0..=80 {
            let line = submission_receipt_line(
                "abc123",
                Some(&entry),
                width,
                SubmissionAnimationPhase::default(),
            );
            assert!(line.width() <= width);
            let text = line.to_string();
            assert!(!text.starts_with('│'));
            assert!(!text.ends_with('│'));
            assert!(!text.contains("│ │"));
        }
    }

    #[test]
    fn footer_uses_full_width_without_changing_side_pane_geometry() {
        let mut app = app();
        let waiting = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: None,
        };
        let view = SubmissionViewState {
            problems: vec![Some(waiting)],
            history: vec![submission_history_entry(1, "B", waiting)],
        };

        let mut footer_rows = Vec::new();
        for side_pane_open in [false, true] {
            if side_pane_open {
                app.toggle_side_pane();
            }
            let buffer = rendered_frontend_buffer_with_submission_view(&app, &view, false, 80, 20);
            let footer = buffer_row_text(&buffer, 1, 18, 78);
            assert!(footer.contains("B - Problem B"));
            assert!(footer.contains("C++"));
            assert!(footer.contains("WJ"));
            footer_rows.push(footer);
            if side_pane_open {
                assert_eq!(buffer.cell((20, 5)).unwrap().symbol(), "│");
                assert!(buffer_symbols(&buffer).contains("+ New Input"));
            }
        }
        assert_eq!(footer_rows[0], footer_rows[1]);
    }

    #[test]
    fn receipt_is_the_only_surface_changed_by_submission_animation_phase() {
        let mut app = app();
        app.toggle_side_pane_mode();
        app.toggle_side_pane();
        let waiting = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: None,
        };
        let view = SubmissionViewState {
            problems: vec![Some(waiting)],
            history: vec![submission_history_entry(1, "B", waiting)],
        };
        let phase_zero = rendered_frontend_buffer_with_submission_view_at_phase(
            &app,
            &view,
            false,
            80,
            20,
            submission_animation_phase(0),
        );
        let phase_three = rendered_frontend_buffer_with_submission_view_at_phase(
            &app,
            &view,
            false,
            80,
            20,
            submission_animation_phase(3),
        );

        for row in 0..20 {
            let before = buffer_row_text(&phase_zero, 0, row, 80);
            let after = buffer_row_text(&phase_three, 0, row, 80);
            if row == 18 {
                assert!(before.contains("WJ   "));
                assert!(after.contains("WJ..."));
            } else {
                assert_eq!(after, before, "non-footer row {row} changed");
            }
        }
        let static_surfaces = buffer_symbols(&phase_three);
        assert!(static_surfaces.contains("SUB │ A"));
        assert!(static_surfaces.contains("B  WJ"));
        assert!(!static_surfaces.contains("B  WJ..."));
    }

    #[test]
    fn shortcut_help_replaces_and_suppresses_the_animated_receipt() {
        let mut app = app();
        app.show_shortcut_help();
        let waiting = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: None,
        };
        let view = SubmissionViewState {
            problems: vec![Some(waiting)],
            history: vec![submission_history_entry(1, "B", waiting)],
        };
        let phase_zero = rendered_frontend_buffer_with_submission_view_at_phase(
            &app,
            &view,
            false,
            100,
            20,
            submission_animation_phase(0),
        );
        let phase_three = rendered_frontend_buffer_with_submission_view_at_phase(
            &app,
            &view,
            false,
            100,
            20,
            submission_animation_phase(3),
        );
        assert_eq!(phase_three, phase_zero);
        let footer = buffer_row_text(&phase_three, 1, 18, 98);
        assert!(footer.contains(": commands"));
        assert!(footer.contains("q quit"));
        assert!(!footer.contains("WJ"));
        assert!(!footer.contains("..."));
    }

    #[test]
    fn footer_extreme_narrow_sizes_are_underflow_safe() {
        let app = app();
        let waiting = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: None,
        };
        let view = SubmissionViewState {
            problems: vec![Some(waiting)],
            history: vec![submission_history_entry(1, "B", waiting)],
        };

        for (width, height) in [
            (0, 0),
            (1, 1),
            (8, 3),
            (16, 5),
            (20, 5),
            (30, 5),
            (40, 5),
            (60, 5),
            (80, 5),
            (100, 5),
            (120, 5),
            (160, 5),
            (200, 5),
            (240, 5),
        ] {
            let _ =
                rendered_frontend_buffer_with_submission_view(&app, &view, false, width, height);
            assert!(
                submission_receipt_line(
                    "abc123",
                    view.history.last(),
                    usize::from(width),
                    SubmissionAnimationPhase::default(),
                )
                .width()
                    <= usize::from(width)
            );
        }
    }

    #[test]
    fn header_is_stable_and_omits_every_submission_state() {
        let states = [
            SubmissionDisplayState {
                current: None,
                attempt: Some(TuiSubmissionAttemptState::Submitting),
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::WaitingForJudge,
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::JudgingProgress {
                        judged: 14,
                        total: 50,
                        provisional: Some(Verdict::WrongAnswer),
                    },
                )),
                attempt: None,
            },
            SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::Accepted),
                ))),
                attempt: Some(TuiSubmissionAttemptState::Unknown),
            },
        ];

        let baseline = rendered_submission_header(None);
        for state in states {
            let rendered = rendered_submission_header(Some(state));
            assert_eq!(rendered, baseline);
            assert!(!rendered.contains("SUB A"));
            assert!(!rendered.contains("Submitting"));
            assert!(!rendered.contains("Unknown"));
        }
    }

    #[test]
    fn submissions_pane_is_newest_first_clipped_and_preserves_multicolor_status() {
        let progress = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::JudgingProgress {
                    judged: 7,
                    total: 15,
                    provisional: Some(Verdict::RuntimeError),
                },
            )),
            attempt: None,
        };
        let accepted = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                SubmissionResult::new(Verdict::Accepted),
            ))),
            attempt: None,
        };
        let view = SubmissionViewState {
            problems: vec![Some(accepted), Some(progress)],
            history: vec![
                submission_history_entry(1, "A", accepted),
                submission_history_entry(2, "B", progress),
            ],
        };

        let text = submissions_content(Some(&view), "abc123", Rect::new(0, 0, SIDE_PANE_WIDTH, 2));
        assert_eq!(text.lines.len(), 2);
        assert!(text.lines[0].to_string().starts_with("B  7/15 RE"));
        assert!(text.lines[1].to_string().starts_with("A  AC"));
        let progress_span = text.lines[0]
            .spans
            .iter()
            .find(|span| span.content == "7/15")
            .unwrap();
        let provisional_span = text.lines[0]
            .spans
            .iter()
            .find(|span| span.content == "RE")
            .unwrap();
        assert_eq!(progress_span.style.fg, Some(Color::Yellow));
        assert_eq!(provisional_span.style.fg, Some(Color::Red));
        assert!(
            text.lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );

        let clipped =
            submissions_content(Some(&view), "abc123", Rect::new(0, 0, SIDE_PANE_WIDTH, 1));
        assert_eq!(clipped.lines.len(), 1);
        assert!(clipped.lines[0].to_string().starts_with("B  7/15 RE"));
        assert!(!clipped.lines[0].to_string().contains("AC"));

        let attempt = SubmissionHistoryEntry {
            state: SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::Accepted),
                ))),
                attempt: Some(TuiSubmissionAttemptState::Unknown),
            },
            ..submission_history_entry(3, "B", accepted)
        };
        let attempt_line = submission_history_line(&attempt, 19).unwrap();
        assert!(attempt_line.to_string().starts_with("B  Unknown"));
        assert!(!attempt_line.to_string().contains("AC"));

        for width in 0..=SIDE_PANE_WIDTH {
            let _ = submissions_content(Some(&view), "abc123", Rect::new(0, 0, width, 2));
        }
    }

    #[test]
    fn submissions_pane_renders_title_empty_state_and_shared_responsive_width() {
        let mut app = app();
        app.toggle_side_pane_mode();
        app.toggle_side_pane();
        let view = SubmissionViewState {
            problems: vec![None],
            history: Vec::new(),
        };
        let render = |app: &WatchApp, width, height| {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            let mut layout = DetailLayout::default();
            let mut info = RenderInfo::default();
            terminal
                .draw(|frame| {
                    info = render_frontend_with_mouse_mode(
                        frame,
                        app,
                        &mut layout,
                        MouseMode::Cells,
                        false,
                        FrontendOverlays {
                            submission_view: Some(&view),
                            ..FrontendOverlays::default()
                        },
                    );
                })
                .unwrap();
            (buffer_symbols(terminal.backend().buffer()), info)
        };

        let (exact, exact_info) = render(&app, 52, 12);
        assert!(exact.contains("Submissions"));
        assert!(exact.contains("No submissions"));
        assert_eq!(exact_info.side_pane_area.unwrap().width, SIDE_PANE_WIDTH);
        assert!(exact_info.samples_area.is_none());
        assert_eq!(exact_info.detail_area.width, MIN_DETAIL_WIDTH);

        let (_, below) = render(&app, 51, 12);
        assert!(below.side_pane_area.is_none());
        assert_eq!(below.detail_area.width, 49);
        assert!(app.side_pane_enabled());

        let (_, above) = render(&app, 53, 12);
        assert_eq!(above.side_pane_area.unwrap().width, SIDE_PANE_WIDTH);
        assert_eq!(above.detail_area.width, MIN_DETAIL_WIDTH + 1);

        for (width, height) in [(0, 0), (1, 1), (8, 3), (28, 8)] {
            let _ = render(&app, width, height);
        }
    }

    #[test]
    fn samples_pane_render_is_identical_after_open_mode_round_trip() {
        let mut app = app();
        app.toggle_side_pane();
        let before = rendered_buffer_text(&app, 80, 16);
        assert!(before.contains("Samples"));
        app.toggle_side_pane_mode();
        app.toggle_side_pane_mode();
        assert_eq!(rendered_buffer_text(&app, 80, 16), before);
    }

    #[test]
    fn submissions_overview_uses_label_only_colors_and_selected_style() {
        let mut app = navigation_test_app(7);
        app.toggle_problem_status_mode();
        let current = |state| {
            Some(SubmissionDisplayState {
                current: Some(state),
                attempt: None,
            })
        };
        let view = SubmissionViewState {
            problems: vec![
                current(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::Accepted),
                ))),
                current(TuiSubmissionState::Status(
                    SubmissionStatus::WaitingForJudge,
                )),
                current(TuiSubmissionState::Status(SubmissionStatus::Finished(
                    SubmissionResult::new(Verdict::WrongAnswer),
                ))),
                current(TuiSubmissionState::Status(
                    SubmissionStatus::JudgingProgress {
                        judged: 14,
                        total: 50,
                        provisional: Some(Verdict::WrongAnswer),
                    },
                )),
                Some(SubmissionDisplayState {
                    current: None,
                    attempt: Some(TuiSubmissionAttemptState::Unknown),
                }),
                current(TuiSubmissionState::TrackingUnavailable),
                None,
            ],
            history: Vec::new(),
        };

        let line = problem_status_line(&app, Some(&view));
        assert_eq!(line.to_string(), "SUB │ A   B   C   D   E   F   G");
        let style = |label: &str| {
            line.spans
                .iter()
                .find(|span| span.content == label)
                .unwrap()
                .style
        };
        assert_eq!(style("A").fg, Some(Color::Green));
        assert!(style("A").add_modifier.contains(Modifier::BOLD));
        assert!(style("A").add_modifier.contains(Modifier::UNDERLINED));

        assert_eq!(style("B").fg, Some(Color::Yellow));
        assert_eq!(style("C").fg, Some(Color::Red));
        assert_eq!(style("D").fg, Some(Color::Yellow));
        assert_eq!(style("E").fg, Some(Color::Red));
        assert_eq!(style("F").fg, Some(Color::Yellow));
        assert_eq!(style("G").fg, Some(Color::DarkGray));

        for problem in ["B", "C", "D", "E", "F", "G"] {
            assert_eq!(style(problem).add_modifier, Modifier::empty());
        }
        for status in ["AC", "WJ", "WA", "14/50", "Unknown", "Untracked", "·"] {
            assert!(!line.spans.iter().any(|span| span.content == status));
        }
    }

    #[test]
    fn submission_palette_maps_every_semantic_tone_to_its_terminal_color() {
        for (tone, color) in [
            (SubmissionTone::None, Color::DarkGray),
            (SubmissionTone::Active, Color::Yellow),
            (SubmissionTone::Waiting, Color::Yellow),
            (SubmissionTone::Success, Color::Green),
            (SubmissionTone::Failure, Color::Red),
            (SubmissionTone::Warning, Color::Yellow),
            (SubmissionTone::Uncertain, Color::Red),
        ] {
            assert_eq!(submission_tone_color(tone), color);
            assert_eq!(submission_tone_style(tone).fg, Some(color));
        }
    }

    #[test]
    fn submission_status_spans_use_effective_state_and_semantic_colors() {
        let current_ac = Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
            SubmissionResult::new(Verdict::Accepted),
        )));
        let submitting = SubmissionDisplayState {
            current: current_ac,
            attempt: Some(TuiSubmissionAttemptState::Submitting),
        };
        let unknown = SubmissionDisplayState {
            current: current_ac,
            attempt: Some(TuiSubmissionAttemptState::Unknown),
        };
        assert_eq!(submitting.compact_label(), "Submitting");
        assert_eq!(unknown.compact_label(), "Unknown");
        assert_eq!(
            submission_status_spans(submitting.effective().unwrap())[0]
                .style
                .fg,
            Some(Color::Yellow)
        );
        assert_eq!(
            submission_status_spans(unknown.effective().unwrap())[0]
                .style
                .fg,
            Some(Color::Red)
        );

        for (current, color) in [
            (TuiSubmissionState::Accepted, Color::Yellow),
            (
                TuiSubmissionState::Status(SubmissionStatus::WaitingForJudge),
                Color::Yellow,
            ),
            (
                TuiSubmissionState::Status(SubmissionStatus::WaitingForRejudge),
                Color::Yellow,
            ),
            (
                TuiSubmissionState::Status(SubmissionStatus::Judging),
                Color::Yellow,
            ),
            (
                TuiSubmissionState::Status(SubmissionStatus::JudgingProgress {
                    judged: 14,
                    total: 50,
                    provisional: None,
                }),
                Color::Yellow,
            ),
            (TuiSubmissionState::TrackingUnavailable, Color::Yellow),
        ] {
            assert_eq!(
                submission_status_spans(
                    SubmissionDisplayState {
                        current: Some(current),
                        attempt: None,
                    }
                    .effective()
                    .unwrap(),
                )[0]
                .style
                .fg,
                Some(color),
                "state={current:?}"
            );
        }
        for verdict in [
            Verdict::WrongAnswer,
            Verdict::TimeLimitExceeded,
            Verdict::MemoryLimitExceeded,
            Verdict::RuntimeError,
            Verdict::CompilationError,
            Verdict::QueryLimitExceeded,
            Verdict::OutputLimitExceeded,
            Verdict::InternalError,
        ] {
            assert_eq!(
                submission_status_spans(
                    SubmissionDisplayState {
                        current: Some(TuiSubmissionState::Status(SubmissionStatus::Finished(
                            SubmissionResult::new(verdict),
                        ))),
                        attempt: None,
                    }
                    .effective()
                    .unwrap(),
                )[0]
                .style
                .fg,
                Some(Color::Red),
                "verdict={verdict:?}"
            );
        }
    }

    #[test]
    fn sample_problem_strip_is_identical_after_round_trip_toggle() {
        let mut app = navigation_test_app(4);
        let samples = problem_status_line(&app, None);
        app.toggle_problem_status_mode();
        assert!(
            problem_status_line(&app, None)
                .to_string()
                .starts_with("SUB │ ")
        );
        app.toggle_problem_status_mode();
        assert_eq!(problem_status_line(&app, None), samples);
    }

    #[test]
    fn submissions_overview_clips_safely_without_adding_a_layout_row() {
        let mut app = navigation_test_app(7);
        app.toggle_problem_status_mode();
        let state = SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::JudgingProgress {
                    judged: 14,
                    total: 50,
                    provisional: Some(Verdict::WrongAnswer),
                },
            )),
            attempt: Some(TuiSubmissionAttemptState::Submitting),
        };
        let view = SubmissionViewState {
            problems: vec![Some(state); 7],
            history: Vec::new(),
        };

        for width in [1, 2, 8, 16, 28, 50, 80] {
            for height in [1, 2, 3, 5, 8, 12] {
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                let mut layout = DetailLayout::default();
                terminal
                    .draw(|frame| {
                        render_frontend_with_mouse_mode(
                            frame,
                            &app,
                            &mut layout,
                            MouseMode::Cells,
                            false,
                            FrontendOverlays {
                                submission_view: Some(&view),
                                ..FrontendOverlays::default()
                            },
                        );
                    })
                    .unwrap();
            }
        }
    }

    #[test]
    fn command_palette_renders_query_selection_shortcuts_and_dedicated_unavailable_status() {
        let mut active_app = app();
        let app = app();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "sw".to_string();

        let rendered =
            rendered_frontend_text_with_palette(&app, false, None, Some(&palette), 100, 20);
        assert!(rendered.contains("Command Palette"));
        assert!(rendered.contains("> sw"));
        assert!(rendered.contains("> Switch Contest"));
        assert!(rendered.contains(" c"));
        assert!(!rendered.contains("unavailable —"));
        assert!(rendered.contains("Unavailable: not in a workspace"));
        assert!(rendered.contains("[↑↓] Select"));

        let buffer =
            rendered_frontend_buffer_with_palette(&app, false, None, Some(&palette), 100, 20);
        assert!(buffer.content().iter().any(|cell| {
            cell.symbol() == "S"
                && cell.fg == Color::DarkGray
                && cell.modifier.contains(Modifier::REVERSED)
        }));

        palette.query = "str".to_string();
        let rendered =
            rendered_frontend_text_with_palette(&app, true, None, Some(&palette), 100, 20);
        assert!(rendered.contains("Start Stress"));
        assert!(rendered.contains("Stop Stress"));
        assert!(rendered.contains("Initialize Stress"));
        assert!(!rendered.contains("unavailable —"));
        assert!(rendered.contains("Unavailable: no source file"));

        palette.selected = 2;
        let rendered =
            rendered_frontend_text_with_palette(&app, true, None, Some(&palette), 100, 20);
        assert!(rendered.contains("Unavailable: stress initialization not required"));

        palette.query = "stop".to_string();
        palette.selected = 0;
        let rendered =
            rendered_frontend_text_with_palette(&app, true, None, Some(&palette), 100, 20);
        assert!(rendered.contains("> Stop Stress"));
        assert!(rendered.contains("Unavailable: stress is not running"));
        let unavailable =
            rendered_frontend_buffer_with_palette(&app, true, None, Some(&palette), 100, 20);
        assert!(unavailable.content().iter().any(|cell| {
            cell.symbol() == "S"
                && cell.fg == Color::DarkGray
                && cell.modifier.contains(Modifier::REVERSED)
        }));

        assert!(active_app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        assert!(active_app.queue_stress(0, 123).is_some());
        let rendered =
            rendered_frontend_text_with_palette(&active_app, true, None, Some(&palette), 100, 20);
        assert!(rendered.contains("> Stop Stress"));
        assert!(!rendered.contains("Unavailable:"));
        let available =
            rendered_frontend_buffer_with_palette(&active_app, true, None, Some(&palette), 100, 20);
        assert!(available.content().iter().any(|cell| {
            cell.symbol() == "S"
                && cell.fg != Color::DarkGray
                && cell.modifier.contains(Modifier::REVERSED)
        }));
    }

    #[test]
    fn command_palette_renders_zero_results_and_is_safe_in_small_frames() {
        let app = app();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "nope".to_string();

        let rendered =
            rendered_frontend_text_with_palette(&app, false, None, Some(&palette), 100, 20);
        assert!(rendered.contains("> nope"));
        assert!(rendered.contains("No matching commands"));

        for (width, height) in [(0, 0), (1, 1), (2, 2), (3, 2), (5, 3), (5, 12), (80, 3)] {
            rendered_frontend_buffer_with_palette(&app, false, None, Some(&palette), width, height);
        }
    }

    #[test]
    fn command_palette_status_row_is_reserved_and_tracks_only_selected_availability() {
        let app = app();
        let frame = Rect::new(0, 0, 76, 20);
        let mut palette = CommandPalette::default();
        palette.open();
        let action_count = palette.filtered_actions().len();

        let unavailable_layout =
            command_palette_layout(frame, action_count, palette.selected_index());
        let unavailable_buffer = rendered_frontend_buffer_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        let status_y = unavailable_layout.status_area.y;
        let status_x = unavailable_layout.status_area.x;
        let status_width = usize::from(unavailable_layout.status_area.width);
        let unavailable_status =
            buffer_row_text(&unavailable_buffer, status_x, status_y, status_width);
        assert!(unavailable_status.contains("Unavailable: no source file"));
        assert!((0..status_width).all(|offset| {
            unavailable_buffer
                .cell((status_x.saturating_add(offset as u16), status_y))
                .unwrap()
                .fg
                == Color::DarkGray
        }));

        assert!(palette.select_next());
        let available_layout =
            command_palette_layout(frame, action_count, palette.selected_index());
        let available_buffer = rendered_frontend_buffer_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        let available_status = buffer_row_text(&available_buffer, status_x, status_y, status_width);
        assert!(available_status.trim().is_empty());
        assert_eq!(available_layout.area, unavailable_layout.area);
        assert_eq!(
            available_layout.command_capacity,
            unavailable_layout.command_capacity
        );
    }

    #[test]
    fn command_palette_status_row_truncates_safely_in_narrow_frames() {
        let app = app();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = "ini".to_string();
        let frame = Rect::new(0, 0, 24, 20);
        let layout = command_palette_layout(frame, 1, 0);
        let buffer = rendered_frontend_buffer_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        let status_y = layout.status_area.y;
        let status_width = usize::from(layout.status_area.width);
        let status = buffer_row_text(&buffer, layout.status_area.x, status_y, status_width);
        assert_eq!(UnicodeWidthStr::width(status.as_str()), status_width);
        assert!(status.contains("Unavailable:"));
        assert!(status.contains('…'));
        assert!(!status.contains("unavailable —"));
    }

    #[test]
    fn command_palette_viewport_follows_selection_without_stored_scroll_state() {
        assert_eq!(command_palette_viewport(3, 0, 6), 0..3);
        assert_eq!(command_palette_viewport(10, 0, 6), 0..6);
        assert_eq!(command_palette_viewport(10, 5, 6), 0..6);
        assert_eq!(command_palette_viewport(10, 6, 6), 1..7);
        assert_eq!(command_palette_viewport(10, 7, 6), 2..8);
        assert_eq!(command_palette_viewport(10, 9, 6), 4..10);
        assert_eq!(command_palette_viewport(10, 9, 0), 0..0);

        let wrapped_to_last = command_palette_viewport(10, 9, 4);
        assert!(wrapped_to_last.contains(&9));
        let after_resize = command_palette_viewport(10, 7, 3);
        assert_eq!(after_resize, 5..8);
        assert!(after_resize.contains(&7));
    }

    #[test]
    fn command_palette_height_tracks_content_and_caps_large_lists() {
        assert_eq!(COMMAND_PALETTE_FIXED_HEIGHT, 7);
        let frame = Rect::new(0, 0, 100, 40);
        let few = command_palette_layout(frame, 3, 0);
        assert_eq!(few.area.height, COMMAND_PALETTE_FIXED_HEIGHT + 3);
        assert_eq!(few.command_capacity, 3);
        assert!(!few.show_scrollbar);

        let many = command_palette_layout(frame, 30, 0);
        assert_eq!(
            many.area.height,
            COMMAND_PALETTE_FIXED_HEIGHT + COMMAND_PALETTE_MAX_VISIBLE_COMMANDS as u16
        );
        assert_eq!(many.command_capacity, COMMAND_PALETTE_MAX_VISIBLE_COMMANDS);
        assert_eq!(many.viewport, 0..COMMAND_PALETTE_MAX_VISIBLE_COMMANDS);
        assert!(many.show_scrollbar);
        assert_eq!(many.command_area.height, 10);
        assert_eq!(many.list_area.height, many.command_area.height);
        assert_eq!(many.scrollbar_gutter.unwrap().height, 10);
        assert_eq!(many.status_area.y, many.command_area.bottom());
        assert_eq!(many.help_area.y, many.status_area.y.saturating_add(2));

        let small = command_palette_layout(Rect::new(0, 0, 40, 9), 30, 12);
        assert_eq!(small.area.height, 9);
        assert_eq!(small.command_capacity, 2);
        assert!(small.viewport.contains(&12));
        assert!(small.show_scrollbar);

        let tiny = command_palette_layout(Rect::new(0, 0, 1, 1), 30, 29);
        assert_eq!(tiny.command_capacity, 0);
        assert_eq!(tiny.viewport, 0..0);
        assert!(!tiny.show_scrollbar);
    }

    #[test]
    fn command_palette_overflow_clips_rows_and_renders_shared_scrollbar_glyphs() {
        let app = app();
        let mut palette = CommandPalette::default();
        palette.open();
        let frame = Rect::new(0, 0, 100, 11);
        let action_count = palette.filtered_actions().len();
        let layout = command_palette_layout(frame, action_count, palette.selected_index());
        assert_eq!(layout.command_capacity, 4);
        assert!(layout.show_scrollbar);

        let buffer = rendered_frontend_buffer_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        let command_y = layout.command_area.y;
        let scrollbar_x = layout.scrollbar_gutter.unwrap().x;
        assert_eq!(buffer.cell((scrollbar_x, command_y)).unwrap().symbol(), "↑");
        assert_eq!(
            buffer
                .cell((
                    scrollbar_x,
                    command_y.saturating_add(layout.command_capacity as u16 - 1),
                ))
                .unwrap()
                .symbol(),
            "↓"
        );
        assert!((0..layout.command_capacity).any(|row| {
            buffer
                .cell((scrollbar_x, command_y.saturating_add(row as u16)))
                .unwrap()
                .symbol()
                == "█"
        }));

        for expected in 1..=5 {
            assert!(palette.select_next());
            assert_eq!(palette.selected_index(), expected);
            let rendered = rendered_frontend_text_with_palette(
                &app,
                false,
                None,
                Some(&palette),
                frame.width,
                frame.height,
            );
            assert!(rendered.contains(palette.selected_action().unwrap().label()));
        }
        let shifted = command_palette_layout(frame, action_count, palette.selected_index());
        assert_eq!(shifted.viewport, 2..6);
        let rendered = rendered_frontend_text_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        assert!(rendered.contains("Open Template"));
        assert!(!rendered.contains("Run Tests"));

        palette.selected = 0;
        assert!(palette.select_previous());
        assert_eq!(palette.selected_index(), action_count - 1);
        let wrapped = command_palette_layout(frame, action_count, palette.selected_index());
        assert_eq!(
            wrapped.viewport,
            action_count - layout.command_capacity..action_count
        );
        let rendered = rendered_frontend_text_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        assert!(rendered.contains("Switch Contest"));

        palette.query = "str".to_string();
        palette.reset_selection();
        let filtered = command_palette_layout(frame, 3, palette.selected_index());
        assert_eq!(filtered.viewport, 0..3);
        assert!(!filtered.show_scrollbar);
        let rendered = rendered_frontend_text_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        assert!(rendered.contains("> Start Stress"));
        assert!(rendered.contains("Stop Stress"));
        assert!(rendered.contains("Initialize Stress"));
    }

    #[test]
    fn command_palette_scrollbar_is_contained_and_preserves_every_modal_border() {
        let app = app();
        let mut palette = CommandPalette::default();
        palette.open();
        palette.query = " ".repeat(200);

        for (width, height) in [(76, 11), (30, 10), (24, 11)] {
            let frame = Rect::new(0, 0, width, height);
            let layout = command_palette_layout(
                frame,
                palette.filtered_actions().len(),
                palette.selected_index(),
            );
            assert!(layout.show_scrollbar, "{width}x{height}");
            let gutter = layout.scrollbar_gutter.unwrap();
            let buffer = rendered_frontend_buffer_with_palette(
                &app,
                false,
                None,
                Some(&palette),
                width,
                height,
            );

            let right_border = layout.area.right().saturating_sub(1);
            let bottom_border = layout.area.bottom().saturating_sub(1);
            assert_eq!(gutter.right(), right_border);
            assert_eq!(gutter.y, layout.command_area.y);
            assert_eq!(gutter.height, layout.command_area.height);
            assert_eq!(
                buffer
                    .cell((layout.area.x, layout.area.y))
                    .unwrap()
                    .symbol(),
                "┌"
            );
            assert_eq!(
                buffer.cell((right_border, layout.area.y)).unwrap().symbol(),
                "┐"
            );
            assert_eq!(
                buffer
                    .cell((layout.area.x, bottom_border))
                    .unwrap()
                    .symbol(),
                "└"
            );
            assert_eq!(
                buffer.cell((right_border, bottom_border)).unwrap().symbol(),
                "┘"
            );
            for x in layout.area.x.saturating_add(1)..right_border {
                assert_eq!(buffer.cell((x, bottom_border)).unwrap().symbol(), "─");
            }
            for y in layout.area.y.saturating_add(1)..bottom_border {
                assert_eq!(buffer.cell((right_border, y)).unwrap().symbol(), "│");
            }

            let symbol_x = gutter.x;
            let border_gap_x = gutter.x.saturating_add(1);
            assert_eq!(
                buffer.cell((symbol_x, layout.area.y)).unwrap().symbol(),
                "─"
            );
            assert_eq!(
                buffer.cell((border_gap_x, layout.area.y)).unwrap().symbol(),
                "─"
            );
            assert_eq!(
                buffer
                    .cell((symbol_x, layout.command_area.y))
                    .unwrap()
                    .symbol(),
                "↑"
            );
            assert_eq!(
                buffer
                    .cell((symbol_x, layout.command_area.bottom().saturating_sub(1),))
                    .unwrap()
                    .symbol(),
                "↓"
            );
            assert!(
                (layout.command_area.y..layout.command_area.bottom())
                    .any(|y| { buffer.cell((symbol_x, y)).unwrap().symbol() == "█" })
            );
            for y in layout.command_area.y..layout.command_area.bottom() {
                let gap = buffer.cell((border_gap_x, y)).unwrap();
                assert_eq!(gap.symbol(), " ");
                assert!(!gap.modifier.contains(Modifier::REVERSED));
            }

            for area in [layout.query_area, layout.status_area, layout.help_area] {
                if area.height == 0 {
                    continue;
                }
                assert!(
                    !["↑", "↓", "█"].contains(&buffer.cell((symbol_x, area.y)).unwrap().symbol())
                );
            }
            assert!(layout.command_area.bottom() <= layout.status_area.y);
            assert!(layout.help_area.bottom() <= bottom_border);

            let rendered = rendered_frontend_text_with_palette(
                &app,
                false,
                None,
                Some(&palette),
                width,
                height,
            );
            assert!(rendered.contains("Command Palette"));
        }
    }

    #[test]
    fn command_palette_selected_rows_fill_list_width_but_not_scrollbar_gutter() {
        let app = app();
        let selected_width = |query: &str| {
            let mut palette = CommandPalette::default();
            palette.open();
            palette.query = query.to_string();
            let frame = Rect::new(0, 0, 76, 20);
            let layout = command_palette_layout(frame, 1, 0);
            let buffer = rendered_frontend_buffer_with_palette(
                &app,
                false,
                None,
                Some(&palette),
                frame.width,
                frame.height,
            );
            let row = layout.list_area.y;
            let start = layout.list_area.x;
            let reversed = (0..layout.list_width)
                .filter(|offset| {
                    buffer
                        .cell((start.saturating_add(*offset as u16), row))
                        .unwrap()
                        .modifier
                        .contains(Modifier::REVERSED)
                })
                .count();
            (layout.list_width, reversed, buffer, start, row)
        };

        let (available_width, available_reversed, _, _, _) = selected_width("toggle debug");
        let (disabled_width, disabled_reversed, disabled, start, row) = selected_width("tes");
        assert_eq!(available_width, disabled_width);
        assert_eq!(available_reversed, available_width);
        assert_eq!(disabled_reversed, disabled_width);
        for offset in 0..disabled_width {
            assert_eq!(
                disabled
                    .cell((start.saturating_add(offset as u16), row))
                    .unwrap()
                    .fg,
                Color::DarkGray
            );
        }

        let mut palette = CommandPalette::default();
        palette.open();
        let frame = Rect::new(0, 0, 76, 10);
        let action_count = palette.filtered_actions().len();
        let layout = command_palette_layout(frame, action_count, 0);
        let buffer = rendered_frontend_buffer_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        let scrollbar_x = layout.scrollbar_gutter.unwrap().x;
        let selected_row = layout.list_area.y;
        assert!(layout.show_scrollbar);
        for x in scrollbar_x..layout.scrollbar_gutter.unwrap().right() {
            assert!(
                !buffer
                    .cell((x, selected_row))
                    .unwrap()
                    .modifier
                    .contains(Modifier::REVERSED)
            );
        }

        assert!(palette.select_next());
        let available_layout =
            command_palette_layout(frame, action_count, palette.selected_index());
        let available_buffer = rendered_frontend_buffer_with_palette(
            &app,
            false,
            None,
            Some(&palette),
            frame.width,
            frame.height,
        );
        let available_row = available_layout
            .list_area
            .y
            .saturating_add((palette.selected_index() - available_layout.viewport.start) as u16);
        assert_eq!(
            (0..available_layout.list_width)
                .filter(|offset| {
                    available_buffer
                        .cell((
                            available_layout.list_area.x.saturating_add(*offset as u16),
                            available_row,
                        ))
                        .unwrap()
                        .modifier
                        .contains(Modifier::REVERSED)
                })
                .count(),
            available_layout.list_width
        );
        let available_gutter = available_layout.scrollbar_gutter.unwrap();
        for x in available_gutter.x..available_gutter.right() {
            assert!(
                !available_buffer
                    .cell((x, available_row))
                    .unwrap()
                    .modifier
                    .contains(Modifier::REVERSED)
            );
        }
    }

    #[test]
    fn command_palette_rows_truncate_unicode_safely_and_prioritize_label() {
        let medium = command_palette_row(">", "Switch Contest", Some("c"), 30);
        assert_eq!(UnicodeWidthStr::width(medium.as_str()), 30);
        assert!(medium.contains("Switch Contest"));
        assert!(medium.contains(" c"));
        assert!(!medium.contains("Unavailable"));

        let narrow = command_palette_row(">", "Run Tests", Some("r"), 10);
        assert_eq!(UnicodeWidthStr::width(narrow.as_str()), 10);
        assert!(narrow.starts_with("> Run"));
        assert!(narrow.contains('…'));

        let no_shortcut = command_palette_row(">", "Stop Stress", None, 30);
        assert_eq!(UnicodeWidthStr::width(no_shortcut.as_str()), 30);
        assert!(no_shortcut.contains("Stop Stress"));
        assert!(!no_shortcut.contains("None"));

        let unicode = command_palette_line(
            ">",
            "競プロを開く",
            Some("界"),
            30,
            Style::default().fg(Color::DarkGray),
            true,
        );
        assert_eq!(unicode.width(), 30);
        assert!(unicode.to_string().contains("競プロを開く"));
        assert!(unicode.to_string().contains("界"));
        assert_eq!(unicode.style.fg, Some(Color::DarkGray));
        assert!(unicode.style.add_modifier.contains(Modifier::BOLD));
        assert!(unicode.style.add_modifier.contains(Modifier::REVERSED));

        for width in 0..=20 {
            let row = command_palette_line(
                ">",
                "競プロを開く",
                Some("界"),
                width,
                Style::default(),
                width % 2 == 0,
            );
            assert_eq!(row.width(), width);
        }

        for width in 0..=12 {
            let fitted =
                fit_command_palette_row("  Unavailable: stress initialization not required", width);
            assert_eq!(UnicodeWidthStr::width(fitted.as_str()), width);
        }
    }

    #[test]
    fn command_palette_list_area_reserves_the_scrollbar_gutter() {
        let command_area = Rect::new(4, 5, 20, 6);
        let gutter = Rect::new(22, 5, 2, 6);

        assert_eq!(
            command_palette_list_area(command_area, Some(gutter)),
            Rect::new(4, 5, 18, 6)
        );
        assert_eq!(command_palette_list_area(command_area, None), command_area);
    }

    #[test]
    fn workspace_footer_and_switch_modal_render_destination_and_error() {
        let mut app = app();
        assert!(
            !rendered_frontend_text_with_palette(&app, false, None, None, 180, 20)
                .contains("c contest")
        );
        app.show_shortcut_help();
        assert!(
            rendered_frontend_text_with_palette(&app, true, None, None, 180, 20)
                .contains("c contest")
        );

        let modal = SwitchContestModal {
            contest_id: "abc467".to_string(),
            destination: Some(PathBuf::from("D:/atcoder/ABC/abc467")),
            error: Some("contest metadata is invalid".to_string()),
            ..SwitchContestModal::default()
        };
        let rendered = rendered_frontend_text(&app, true, Some(&modal));
        assert!(rendered.contains("Switch Contest"));
        assert!(rendered.contains("> abc467"));
        assert!(rendered.contains("D:/atcoder/ABC/abc467"));
        assert!(rendered.contains("contest metadata is invalid"));
        assert!(rendered.contains("[Esc] Cancel"));
        assert!(!rendered.contains("[Enter]"));
    }

    #[test]
    fn open_source_modal_renders_fixed_languages_current_missing_destination_and_actions() {
        let temp = tempfile::tempdir().unwrap();
        let cpp = temp.path().join("A.cpp");
        fs::write(&cpp, "source").unwrap();
        let mut app = app();
        app.source_changed(0, cpp.clone(), Language::Cpp);
        let mut controller = super::super::OpenSourceController::new(temp.path(), Language::Python);
        assert!(controller.open(&app));
        assert_eq!(controller.modal().unwrap().selected_path().unwrap(), cpp);

        let rendered = rendered_open_source_text(&app, controller.modal().unwrap(), 100, 20);
        assert!(rendered.contains("Open Source"));
        assert!(rendered.contains("Problem: A"));
        let cpp_position = rendered.find("C++").unwrap();
        let python_position = rendered.find("Python").unwrap();
        assert!(cpp_position < python_position);
        assert!(rendered.contains("C++       current"));
        assert!(rendered.contains("Python    not created"));
        assert!(rendered.contains("A.cpp"));
        assert!(rendered.contains("[Enter] Open"));

        controller.modal.as_mut().unwrap().selected_language = Language::Python;
        assert_eq!(
            controller.modal().unwrap().selected_path().unwrap(),
            temp.path().join("A.py")
        );
        let rendered = rendered_open_source_text(&app, controller.modal().unwrap(), 100, 20);
        assert!(rendered.contains("A.py"));
        assert!(rendered.contains("[i] Create & Open"));
        assert!(rendered.contains("C++       current"));
    }

    #[test]
    fn open_source_modal_truncates_unicode_destination_and_survives_narrow_tiny_frames() {
        let root = tempfile::tempdir().unwrap();
        let unicode = root
            .path()
            .join("非常に長いコンテスト保存先")
            .join("さらに長いディレクトリ名");
        fs::create_dir_all(&unicode).unwrap();
        let app = app();
        let mut controller = super::super::OpenSourceController::new(&unicode, Language::Python);
        assert!(controller.open(&app));
        controller.modal.as_mut().unwrap().error =
            Some("No editor configured.\nSet VISUAL or EDITOR, or configure [editor].".to_string());
        let actual_path = unicode.join("A.py");

        let narrow = rendered_open_source_text(&app, controller.modal().unwrap(), 32, 16);
        assert!(narrow.contains("Open Source"));
        assert!(narrow.contains("Problem: A"));
        assert!(narrow.contains('…'));
        assert!(!narrow.contains(&actual_path.display().to_string()));

        for (width, height) in [(20, 8), (8, 4), (1, 1), (0, 0)] {
            let _ = rendered_open_source_text(&app, controller.modal().unwrap(), width, height);
        }
    }

    #[test]
    fn submit_modal_renders_candidates_policy_current_state_and_confirmation_keys() {
        let temp = tempfile::tempdir().unwrap();
        let mut modal = SubmitModal {
            key: crate::tui::submission::SubmissionKey::new("abc123", "abc123_a"),
            problem_index: "A".to_string(),
            problem_title: "Problem A".to_string(),
            candidates: vec![
                super::super::SubmitSourceCandidate {
                    language: Language::Cpp,
                    path: temp.path().join("A.cpp"),
                },
                super::super::SubmitSourceCandidate {
                    language: Language::Python,
                    path: temp.path().join("A.py"),
                },
            ],
            selected: 1,
            python_runtime: crate::language::PythonRuntime::PyPy,
            starting_generation: None,
            current_submission: Some(SubmissionDisplayState {
                current: Some(TuiSubmissionState::Status(
                    SubmissionStatus::WaitingForJudge,
                )),
                attempt: None,
            }),
            error: None,
        };

        let rendered = rendered_submit_text(&app(), &modal, 100, 24);
        assert!(rendered.contains("Submit"));
        assert!(rendered.contains("Problem   A - Problem A"));
        assert!(rendered.contains("A.cpp"));
        assert!(rendered.contains("A.py"));
        assert!(rendered.contains("Python / PyPy"));
        assert!(rendered.contains("Current submission: WJ"));
        assert!(rendered.contains("[Enter] Submit"));
        assert!(rendered.contains("[Esc] Cancel"));
        assert!(!rendered.contains("GCC 15"));
        let current_line = padded_submission_status_line(
            "Current submission: ",
            modal.current_submission.unwrap().effective().unwrap(),
            40,
        );
        assert_eq!(current_line.spans[0].content, "Current submission: ");
        assert_eq!(current_line.spans[0].style, Style::default());
        assert_eq!(current_line.spans[1].content, "WJ");
        assert_eq!(current_line.spans[1].style.fg, Some(Color::Yellow));
        assert_eq!(current_line.spans[1].style.add_modifier, Modifier::empty());
        let current = modal.current_submission.unwrap().effective().unwrap();
        for width in 0..=24 {
            assert_eq!(
                padded_submission_status_line("Current submission: ", current, width).to_string(),
                fit_command_palette_row("Current submission: WJ", width)
            );
        }

        modal.current_submission = Some(SubmissionDisplayState {
            current: Some(TuiSubmissionState::Accepted),
            attempt: None,
        });
        let accepted = rendered_submit_text(&app(), &modal, 100, 24);
        assert!(accepted.contains("Current submission: WJ"));
        assert!(!accepted.contains("Accepted"));

        modal.current_submission = Some(SubmissionDisplayState {
            current: Some(TuiSubmissionState::Status(
                SubmissionStatus::WaitingForJudge,
            )),
            attempt: Some(TuiSubmissionAttemptState::Submitting),
        });
        let resubmitting = rendered_submit_text(&app(), &modal, 100, 24);
        assert!(resubmitting.contains("Current submission: Submitting"));
        assert!(!resubmitting.contains("Current submission: WJ"));
        assert!(!resubmitting.contains("NEW"));

        for (width, height) in [(32, 16), (12, 8), (1, 1), (0, 0)] {
            let _ = rendered_submit_text(&app(), &modal, width, height);
        }
    }

    #[test]
    fn template_modal_renders_states_actions_and_fixed_rows() {
        let temp = tempfile::tempdir().unwrap();
        let templates_dir = temp.path().join("templates");
        let mut controller = super::super::EditorTargetController::new(
            temp.path(),
            Language::Python,
            Ok(templates_dir.clone()),
        );
        let mut app = app();
        let current_cpp =
            crate::workspace::source_file_path(temp.path(), "A", Language::Cpp).unwrap();
        assert!(app.source_changed(0, current_cpp, Language::Cpp));

        fs::create_dir(&templates_dir).unwrap();
        let cpp = crate::template::source_template_path(&templates_dir, Language::Cpp);
        fs::write(&cpp, "custom").unwrap();
        controller.open_template(&app);
        let rendered = rendered_editor_target_text(&app, controller.modal().unwrap(), 100, 20);
        let cpp_position = rendered.find("C++").unwrap();
        let python_position = rendered.find("Python").unwrap();
        assert!(cpp_position < python_position);
        let cpp_row = rendered
            .lines()
            .find(|line| line.contains("cpp.cpp"))
            .unwrap();
        let python_row = rendered
            .lines()
            .find(|line| line.contains("python.py"))
            .unwrap();
        assert!(!cpp_row.contains("Default"));
        assert!(python_row.contains("Default"));
        assert_eq!(cpp_row.find("Ready"), python_row.find("Missing"));
        assert!(rendered.contains("cpp.cpp"));
        assert!(rendered.contains("python.py"));
        assert!(rendered.contains("Ready"));
        assert!(rendered.contains("Missing"));
        assert!(rendered.contains("Default"));
        assert!(rendered.contains("Path"));
        assert!(rendered.contains("[Enter] Open"));
        assert!(!rendered.contains("Problem:"));
    }

    #[test]
    fn template_modal_renders_all_actions_and_unicode_safe_responsive_layouts() {
        let temp = tempfile::tempdir().unwrap();
        let templates = temp.path().join("templates");
        fs::create_dir(&templates).unwrap();
        let cpp = crate::template::source_template_path(&templates, Language::Cpp);
        fs::write(&cpp, "// ready\n").unwrap();
        let ready = OpenTemplateModal::new(Ok(templates.clone()), Language::Cpp, Language::Cpp);
        let rendered = rendered_editor_target_text(&app(), &ready, 76, 15);
        assert!(rendered.contains("[Enter] Open"));
        assert!(rendered.contains("[↑↓ / j/k] Select"));

        fs::write(&cpp, [0xff, 0xfe]).unwrap();
        let rendered = rendered_editor_target_text(&app(), &ready, 76, 15);
        assert!(rendered.contains("Invalid"));
        assert!(rendered.contains("[Enter] Open to Repair"));
        assert!(rendered.contains("UTF-8"));

        fs::remove_file(&cpp).unwrap();
        fs::create_dir(&cpp).unwrap();
        let rendered = rendered_editor_target_text(&app(), &ready, 76, 15);
        assert!(rendered.contains("Invalid"));
        assert!(rendered.contains("source template must"));
        assert!(!rendered.contains("[Enter]"));

        let unicode_templates =
            PathBuf::from(r"C:\Users\ユーザー\非常に長いテンプレートディレクトリ\さらに長い保存先");
        let narrow_modal =
            OpenTemplateModal::new(Ok(unicode_templates), Language::Cpp, Language::Cpp);
        let narrow = rendered_editor_target_text(&app(), &narrow_modal, 48, 15);
        assert!(narrow.contains("C++"));
        assert!(narrow.contains("cpp.cpp"));
        assert!(narrow.contains("Missing"));
        assert!(narrow.contains("Default"));
        assert!(narrow.contains('…'));
        assert!(!narrow.contains('\u{fffd}'));
        for (width, height) in [(20, 8), (8, 4), (1, 1), (0, 0)] {
            let _ = rendered_editor_target_text(&app(), &narrow_modal, width, height);
        }

        let mut terminal = Terminal::new(TestBackend::new(76, 15)).unwrap();
        terminal
            .draw(|frame| {
                render_open_template_modal(frame, &narrow_modal);
            })
            .unwrap();
        let selected = terminal.backend().buffer().cell((1, 1)).unwrap();
        assert_eq!(selected.symbol(), ">");
        assert!(selected.modifier.contains(Modifier::BOLD));
        assert!(selected.modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn missing_and_running_switch_modals_explain_confirmation_and_cancellation() {
        let app = app();
        let missing = SwitchContestModal {
            contest_id: "abc470".to_string(),
            destination: Some(PathBuf::from("D:/atcoder/ABC/abc470")),
            target: Some(super::super::ContestSwitchTarget::Missing),
            ..SwitchContestModal::default()
        };

        let rendered = rendered_frontend_text(&app, true, Some(&missing));
        assert!(rendered.contains("Contest does not exist."));
        assert!(rendered.contains("[Enter] Create & Switch"));

        let creating = SwitchContestModal {
            state: SwitchContestModalState::Creating,
            progress: vec![super::super::ContestOperationProgress::ProblemFetching {
                index: "A".to_string(),
                current: 1,
                total: 2,
            }],
            ..missing
        };
        let rendered = rendered_frontend_text(&app, true, Some(&creating));
        assert!(rendered.contains("Creating abc470"));
        assert!(rendered.contains("[1/2] Fetching A..."));
        assert!(rendered.contains("cannot be cancelled"));

        let repair = SwitchContestModal {
            contest_id: "abc470".to_string(),
            destination: Some(PathBuf::from("D:/atcoder/ABC/abc470")),
            target: Some(super::super::ContestSwitchTarget::RepairRequired),
            ..SwitchContestModal::default()
        };
        let rendered = rendered_frontend_text(&app, true, Some(&repair));
        assert!(rendered.contains("Contest data requires repair."));
        assert!(rendered.contains("[Enter] Repair & Switch"));

        let repairing = SwitchContestModal {
            state: SwitchContestModalState::Repairing,
            mutation: Some(super::super::ContestSwitchMutation::Repair),
            progress: vec![super::super::ContestOperationProgress::WorkspaceRepaired {
                destination: PathBuf::from("D:/atcoder/ABC/abc470"),
            }],
            ..repair
        };
        let rendered = rendered_frontend_text(&app, true, Some(&repairing));
        assert!(rendered.contains("Repairing abc470"));
        assert!(rendered.contains("Contest repaired"));
        assert!(rendered.contains("Repair is running and cannot be cancelled."));

        let failed = SwitchContestModal {
            state: SwitchContestModalState::Failed,
            error: Some("network unavailable".to_string()),
            ..repairing
        };
        let rendered = rendered_frontend_text(&app, true, Some(&failed));
        assert!(rendered.contains("Repair & Switch failed:"));
        assert!(rendered.contains("[Enter] Retry"));
    }

    #[test]
    fn refresh_modal_renders_progress_failure_help_and_tiny_frames() {
        let app = app();
        let running = RefreshContestModal {
            contest_id: "abc469".to_string(),
            state: RefreshContestModalState::Running,
            progress: vec![
                super::super::ContestOperationProgress::ContestFetched {
                    contest_id: "abc469".to_string(),
                    problems: 7,
                },
                super::super::ContestOperationProgress::ProblemFetching {
                    index: "C".to_string(),
                    current: 3,
                    total: 7,
                },
            ],
            error: None,
        };
        let rendered = rendered_refresh_text(&app, &running, 100, 20);
        assert!(rendered.contains("Refresh Contest"));
        assert!(rendered.contains("Contest: abc469"));
        assert!(rendered.contains("Found 7 problems in abc469"));
        assert!(rendered.contains("[3/7] Fetching C..."));
        assert!(rendered.contains("cannot be cancelled"));
        assert!(!rendered.contains("Contest refreshed"));

        let failed = RefreshContestModal {
            state: RefreshContestModalState::Failed,
            error: Some("network unavailable ".repeat(30)),
            ..running
        };
        let rendered = rendered_refresh_text(&app, &failed, 48, 14);
        assert!(rendered.contains("Refresh failed:"));
        assert!(rendered.contains("network unavailable"));
        assert!(rendered.contains("[Enter] Retry"));
        assert!(rendered.contains("[Esc] Close"));
        assert!(rendered.contains('…'));

        for (width, height) in [(32, 10), (16, 6), (8, 4), (1, 1), (0, 0)] {
            let _ = rendered_refresh_text(&app, &failed, width, height);
        }
    }

    fn wrap_text(text: &str, width: u16) -> Text<'static> {
        let segments = [text];
        let document = DetailDocument::from_borrowed_segments(&segments);
        wrap_detail_document(&document, width)
    }

    #[test]
    fn max_scroll_has_no_off_by_one_and_is_not_truncated_to_u16() {
        assert_eq!(max_scroll(0, 0), 0);
        assert_eq!(max_scroll(3, 3), 0);
        assert_eq!(max_scroll(4, 3), 1);
        assert_eq!(max_scroll(10, 3), 7);
        assert_eq!(max_scroll(100_000, 30), 99_970);
        assert_eq!(max_scroll(usize::MAX, 0), usize::MAX);
    }

    #[test]
    fn viewport_text_extracts_top_middle_and_bottom_without_cloning_the_document() {
        fn visual_lines(count: usize) -> Text<'static> {
            Text::from(
                (0..count)
                    .map(|line| Line::from(format!("line-{line}")))
                    .collect::<Vec<_>>(),
            )
        }

        assert_eq!(
            text_lines(&viewport_text(visual_lines(10), 0, 3)),
            ["line-0", "line-1", "line-2"]
        );
        assert_eq!(
            text_lines(&viewport_text(visual_lines(10), 4, 3)),
            ["line-4", "line-5", "line-6"]
        );
        assert_eq!(
            text_lines(&viewport_text(visual_lines(10), 7, 3)),
            ["line-7", "line-8", "line-9"]
        );
    }

    #[test]
    fn viewport_text_handles_zero_height_and_scroll_past_the_end() {
        let lines = Text::from(vec![Line::from("a"), Line::from("b")]);
        assert!(text_lines(&viewport_text(lines, 0, 0)).is_empty());

        let lines = Text::from(vec![Line::from("a"), Line::from("b")]);
        assert!(text_lines(&viewport_text(lines, 10, 1)).is_empty());
    }

    #[test]
    fn rendered_max_clamps_an_absolute_scroll_that_is_past_the_new_bottom() {
        let mut app = app();
        app.scroll_detail_down(100_000);

        let info = render_info(&app, 20, 7);
        let max_detail_scroll = info.max_detail_scroll.unwrap();
        assert!(max_detail_scroll < 100_000);

        app.clamp_detail_scroll(max_detail_scroll);
        assert_eq!(app.detail_scroll(), max_detail_scroll);
    }

    #[test]
    fn large_initial_render_reports_unknown_max_while_small_render_is_exact() {
        assert!(render_info(&app(), 80, 30).max_detail_scroll.is_some());

        let large = large_compile_error_app();
        assert_eq!(render_info(&large, 80, 30).max_detail_scroll, None);
    }

    #[test]
    fn background_count_makes_the_next_large_render_exact() {
        let app = large_compile_error_app();
        let backend = TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();
        let mut info = RenderInfo::default();

        terminal
            .draw(|frame| info = render(frame, &app, &mut layout))
            .unwrap();
        assert_eq!(info.max_detail_scroll, None);
        assert!(info.detail_scrollbar.is_none());

        let document = DetailDocument::from_app(&app);
        layout.complete_structure_for_test(&document);
        layout.stage_analysis_command(&document);

        let Some(crate::tui::detail_layout::DetailAnalysisCommand::Count(request)) =
            layout.take_analysis_command()
        else {
            panic!("large render must stage background counting");
        };
        let mut never_cancel = || false;
        let count = request
            .structure
            .count_chunks(
                &request.snapshot,
                request.identity.layout_width,
                request.anchor,
                &mut never_cancel,
            )
            .unwrap();
        assert!(
            layout.apply_count_result(crate::tui::detail_layout::DetailCountResult {
                identity: request.identity,
                exact_layout_index: count.exact_layout_index,
                anchor: request.anchor,
                anchor_visual_row: count.anchor_visual_row,
                anchor_row_raw_start: count.anchor_row_raw_start,
            })
        );

        terminal
            .draw(|frame| info = render(frame, &app, &mut layout))
            .unwrap();
        assert!(info.max_detail_scroll.is_some());
        assert!(info.detail_scrollbar.is_some());
    }

    #[test]
    fn semantic_header_hover_highlights_only_the_shared_interactive_row() {
        let app = foldable_app("actual body".to_string());
        let (_, initial) = render_with_pointer_position(&app, None, 100, 40);
        let target = *initial
            .detail_section_headers
            .iter()
            .find(|header| header.kind == DetailSectionKind::Expected)
            .unwrap();
        let pointer = (target.area.right().saturating_sub(1), target.area.y);

        assert_eq!(
            initial.detail_section_header_at(app.detail_revision(), pointer.0, pointer.1),
            Some(target)
        );
        assert!(
            initial
                .detail_section_header_at(app.detail_revision(), target.area.right(), target.area.y)
                .is_none()
        );

        let (hovered, hovered_info) = render_with_pointer_position(&app, Some(pointer), 100, 40);
        let hovered_target = hovered_info
            .detail_section_header_at(app.detail_revision(), pointer.0, pointer.1)
            .unwrap();
        assert_eq!(hovered_target, target);
        assert!(
            (hovered_target.area.x..hovered_target.area.right()).all(|column| {
                hovered.cell((column, hovered_target.area.y)).unwrap().bg == Color::DarkGray
            })
        );

        let (outside, _) =
            render_with_pointer_position(&app, Some((target.area.right(), target.area.y)), 100, 40);
        assert!((target.area.x..target.area.right()).all(|column| {
            outside.cell((column, target.area.y)).unwrap().bg != Color::DarkGray
        }));
    }

    #[test]
    fn semantic_header_hover_survives_folding_at_the_same_pointer_row() {
        let mut app = foldable_app("actual body".to_string());
        let (_, expanded) = render_with_pointer_position(&app, None, 100, 40);
        let expanded_input = *expanded
            .detail_section_headers
            .iter()
            .find(|header| header.kind == DetailSectionKind::Input)
            .unwrap();
        let pointer = (
            expanded_input.area.x.saturating_add(1),
            expanded_input.area.y,
        );
        let (expanded_hover, _) = render_with_pointer_position(&app, Some(pointer), 100, 40);
        assert_eq!(expanded_hover.cell(pointer).unwrap().bg, Color::DarkGray);

        app.toggle_detail_section(DetailSectionKind::Input);
        let (folded_hover, folded) = render_with_pointer_position(&app, Some(pointer), 100, 40);
        let folded_input = folded
            .detail_section_header_at(app.detail_revision(), pointer.0, pointer.1)
            .unwrap();
        assert_eq!(folded_input.kind, DetailSectionKind::Input);
        assert_eq!(folded_input.area.y, expanded_input.area.y);
        assert_eq!(folded_hover.cell(pointer).unwrap().bg, Color::DarkGray);
        assert_eq!(
            folded_hover
                .cell((folded_input.area.x, folded_input.area.y))
                .unwrap()
                .symbol(),
            "▶"
        );
    }

    #[test]
    fn semantic_header_hover_is_shared_by_normal_debug_and_stress_details() {
        for app in [
            semantic_sample_app(false),
            semantic_sample_app(true),
            foldable_app("actual body".to_string()),
            user_input_detail_app(),
        ] {
            let (_, initial) = render_with_pointer_position(&app, None, 100, 40);
            let target = initial.detail_section_headers[0];
            let pointer = (target.area.x, target.area.y);
            let (hovered, _) = render_with_pointer_position(&app, Some(pointer), 100, 40);
            assert_eq!(hovered.cell(pointer).unwrap().bg, Color::DarkGray);
        }
    }

    #[test]
    fn fold_animation_clips_the_same_semantic_bodies_for_test_stress_and_user_input_details() {
        for (app, kind, body) in [
            (
                semantic_sample_app(false),
                DetailSectionKind::Expected,
                "expected",
            ),
            (
                semantic_sample_app(true),
                DetailSectionKind::Input,
                "sample input",
            ),
            (
                foldable_app("actual body".to_string()),
                DetailSectionKind::Input,
                "input body",
            ),
            (
                user_input_detail_app(),
                DetailSectionKind::Input,
                "user input body",
            ),
        ] {
            let hidden_frame = DetailFoldAnimationFrame {
                kind,
                expanded_fraction: 0.0,
            };
            let (hidden, hidden_info) =
                render_with_pointer_and_animation(&app, None, Some(hidden_frame), 100, 40);
            assert!(
                hidden_info
                    .detail_section_headers
                    .iter()
                    .any(|header| header.kind == kind)
            );
            assert!(!buffer_symbols(&hidden).contains(body));

            let shown_frame = DetailFoldAnimationFrame {
                kind,
                expanded_fraction: 1.0,
            };
            let (shown, _) =
                render_with_pointer_and_animation(&app, None, Some(shown_frame), 100, 40);
            assert!(buffer_symbols(&shown).contains(body));
        }
    }

    #[test]
    fn fold_animation_keeps_hover_on_the_current_header_layout() {
        let app = foldable_app("actual body\nsecond row\nthird row".to_string());
        let frame = DetailFoldAnimationFrame {
            kind: DetailSectionKind::Actual,
            expanded_fraction: 0.5,
        };
        let (_, initial) = render_with_pointer_and_animation(&app, None, Some(frame), 100, 40);
        let target = *initial
            .detail_section_headers
            .iter()
            .find(|header| header.kind == DetailSectionKind::Actual)
            .unwrap();
        let pointer = (target.area.right().saturating_sub(1), target.area.y);

        let (hovered, hovered_info) =
            render_with_pointer_and_animation(&app, Some(pointer), Some(frame), 100, 40);

        assert_eq!(
            hovered_info.detail_section_header_at(app.detail_revision(), pointer.0, pointer.1),
            Some(target)
        );
        assert_eq!(hovered.cell(pointer).unwrap().bg, Color::DarkGray);
    }

    #[test]
    fn fold_animation_uses_the_same_wrap_width_as_the_rendered_detail() {
        // A 100-column terminal leaves a 98-column detail pane inside the outer border.
        // With no scrollbar this body is one visual row, so a 50% frame rounds to the
        // complete row rather than clipping its final column.
        let body = "x".repeat(98);
        let app = foldable_app(body.clone());
        let frame = DetailFoldAnimationFrame {
            kind: DetailSectionKind::Actual,
            expanded_fraction: 0.5,
        };

        let (rendered, info) = render_with_pointer_and_animation(&app, None, Some(frame), 100, 40);

        assert!(info.detail_scrollbar.is_none());
        assert!(buffer_symbols(&rendered).contains(&body));
    }

    #[test]
    fn long_fold_animation_limits_scroll_range_and_is_resize_safe() {
        let mut app = foldable_app("actual body\n".repeat(1_000));
        let expanded = render_info(&app, 80, 20).max_detail_scroll.unwrap();
        assert!(expanded > 900);

        let frame = DetailFoldAnimationFrame {
            kind: DetailSectionKind::Actual,
            expanded_fraction: 1.0,
        };
        let (_, animated) = render_with_pointer_and_animation(&app, None, Some(frame), 80, 20);
        let animated_max = animated.max_detail_scroll.unwrap();
        assert!(animated_max < expanded);

        app.scroll_detail_down(usize::MAX);
        for (width, height) in [(1, 1), (2, 3), (20, 5), (100, 40)] {
            let _ = render_with_pointer_and_animation(
                &app,
                None,
                Some(DetailFoldAnimationFrame {
                    kind: DetailSectionKind::Actual,
                    expanded_fraction: 0.5,
                }),
                width,
                height,
            );
        }
    }

    #[test]
    fn visible_fold_headers_come_from_the_materialized_lazy_viewport_before_exact_count() {
        let mut app = foldable_app("actual body\n".repeat(3_000));
        let backend = TestBackend::new(80, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();

        let expanded = render_with_layout(&mut terminal, &app, &mut layout);
        assert_eq!(expanded.max_detail_scroll, None);
        assert!(
            expanded
                .detail_section_headers
                .iter()
                .any(|header| header.kind == DetailSectionKind::Actual)
        );

        app.toggle_detail_section(DetailSectionKind::Actual);
        let collapsed = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(
            collapsed
                .detail_section_headers
                .iter()
                .any(|header| header.kind == DetailSectionKind::Stderr)
        );
    }

    #[test]
    fn collapsing_a_large_actual_reduces_exact_scroll_range() {
        let mut app = foldable_app("actual body\n".repeat(1_000));
        let backend = TestBackend::new(80, 20);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();

        let expanded = render_with_layout(&mut terminal, &app, &mut layout);
        let expanded_max = expanded.max_detail_scroll.unwrap();
        assert!(expanded_max > 900);

        app.toggle_detail_section(DetailSectionKind::Actual);
        let collapsed = render_with_layout(&mut terminal, &app, &mut layout);
        let collapsed_max = collapsed.max_detail_scroll.unwrap();
        assert!(collapsed_max < expanded_max);
    }

    #[test]
    fn pixels_mode_renders_fractional_thumb_while_cells_mode_keeps_whole_cells() {
        let mut app = foldable_app("actual body\n".repeat(100));
        let mut probe_terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let mut probe_layout = DetailLayout::default();
        let probe = render_with_layout(&mut probe_terminal, &app, &mut probe_layout);
        let maximum = probe.max_detail_scroll.unwrap();
        let detail_area = probe.detail_area;
        let scroll = (1..maximum)
            .find(|scroll| {
                let geometry = DetailScrollbarGeometry::new(
                    detail_area,
                    maximum,
                    *scroll,
                    usize::from(detail_area.height),
                    &[],
                )
                .unwrap();
                let projection = geometry.pixel_projection(17).unwrap();
                !projection.thumb_top_px().is_multiple_of(17)
                    && geometry.thumb_start_row
                        == u16::try_from(projection.thumb_top_px() / 17).unwrap()
            })
            .unwrap();
        app.set_detail_scroll_from_user(scroll);

        let mut cells_terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let mut cells_layout = DetailLayout::default();
        let cells_info = render_with_layout(&mut cells_terminal, &app, &mut cells_layout);
        let cells_geometry = &cells_info.detail_scrollbar.as_ref().unwrap().geometry;
        assert!(
            cells_info
                .detail_scrollbar
                .as_ref()
                .unwrap()
                .pixel_geometry
                .is_none()
        );
        assert_eq!(
            cells_terminal
                .backend()
                .buffer()
                .cell((cells_geometry.gutter.x, cells_geometry.thumb_start_row))
                .unwrap()
                .symbol(),
            "█"
        );

        let metrics = TerminalPixelMetrics::validated(80, 20, 800, 340, 10, 17).unwrap();
        let mut pixels_terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let mut pixels_layout = DetailLayout::default();
        let mut pixels_info = RenderInfo::default();
        pixels_terminal
            .draw(|frame| {
                pixels_info = render_with_mouse_mode(
                    frame,
                    &app,
                    &mut pixels_layout,
                    MouseMode::Pixels {
                        metrics,
                        origin: PixelCoordinateOrigin::ZeroBased,
                        generation: 7,
                    },
                );
            })
            .unwrap();
        let pixels_scrollbar = pixels_info.detail_scrollbar.as_ref().unwrap();
        assert!(pixels_scrollbar.pixel_geometry.is_some());
        let projection = pixels_scrollbar.geometry.pixel_projection(17).unwrap();
        let top_row = u16::try_from(projection.thumb_top_px() / 17).unwrap();
        let bottom_row = u16::try_from(projection.thumb_bottom_px() / 17).unwrap();
        let top_cell = pixels_terminal
            .backend()
            .buffer()
            .cell((pixels_scrollbar.geometry.gutter.x, top_row))
            .unwrap();
        let bottom_cell = pixels_terminal
            .backend()
            .buffer()
            .cell((pixels_scrollbar.geometry.gutter.x, bottom_row))
            .unwrap();
        let block_symbols = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        assert_ne!(top_cell.symbol(), "█");
        assert!(block_symbols.contains(&top_cell.symbol()));
        assert!(block_symbols.contains(&bottom_cell.symbol()));
        assert!(bottom_cell.modifier.contains(Modifier::REVERSED));

        let transitioned_x = pixels_scrollbar.geometry.gutter.x;
        pixels_terminal
            .draw(|frame| {
                pixels_info =
                    render_with_mouse_mode(frame, &app, &mut pixels_layout, MouseMode::Cells);
            })
            .unwrap();
        let cells_scrollbar = pixels_info.detail_scrollbar.as_ref().unwrap();
        assert!(cells_scrollbar.pixel_geometry.is_none());
        assert_eq!(cells_scrollbar.geometry.gutter.x, transitioned_x);
        let transitioned_buffer = pixels_terminal.backend().buffer();
        assert_eq!(
            transitioned_buffer
                .cell((transitioned_x, cells_scrollbar.geometry.thumb_start_row))
                .unwrap()
                .symbol(),
            "█"
        );
        for row in
            cells_scrollbar.geometry.track_start_row..cells_scrollbar.geometry.track_end_row()
        {
            assert!(
                !transitioned_buffer
                    .cell((transitioned_x, row))
                    .unwrap()
                    .modifier
                    .contains(Modifier::REVERSED)
            );
        }
    }

    #[test]
    fn fold_hides_and_restores_scrollbar_without_stale_gutter_cells() {
        let mut app = foldable_app("actual body\n".repeat(100));
        let mut terminal = Terminal::new(TestBackend::new(80, 40)).unwrap();
        let mut layout = DetailLayout::default();

        let expanded = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(expanded.detail_scrollbar.is_some());

        for kind in [
            DetailSectionKind::Input,
            DetailSectionKind::Expected,
            DetailSectionKind::Actual,
            DetailSectionKind::Stderr,
        ] {
            app.toggle_detail_section(kind);
        }
        let collapsed = render_with_layout(&mut terminal, &app, &mut layout);
        assert_eq!(collapsed.max_detail_scroll, Some(0));
        assert!(collapsed.detail_scrollbar.is_none());

        let mut fresh_terminal = Terminal::new(TestBackend::new(80, 40)).unwrap();
        let mut fresh_layout = DetailLayout::default();
        let fresh_collapsed = render_with_layout(&mut fresh_terminal, &app, &mut fresh_layout);
        assert!(fresh_collapsed.detail_scrollbar.is_none());
        assert_eq!(
            terminal.backend().buffer(),
            fresh_terminal.backend().buffer()
        );

        app.toggle_detail_section(DetailSectionKind::Actual);
        let reexpanded = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(reexpanded.detail_scrollbar.is_some());

        let maximum = reexpanded.max_detail_scroll.unwrap();
        let detail_area = reexpanded.detail_area;
        let scroll = (1..maximum)
            .find(|scroll| {
                let geometry = DetailScrollbarGeometry::new(
                    detail_area,
                    maximum,
                    *scroll,
                    usize::from(detail_area.height),
                    &[],
                )
                .unwrap();
                !geometry
                    .pixel_projection(17)
                    .unwrap()
                    .thumb_top_px()
                    .is_multiple_of(17)
            })
            .unwrap();
        app.set_detail_scroll_from_user(scroll);

        let metrics = TerminalPixelMetrics::validated(80, 40, 800, 680, 10, 17).unwrap();
        let mut fractional = RenderInfo::default();
        terminal
            .draw(|frame| {
                fractional = render_with_mouse_mode(
                    frame,
                    &app,
                    &mut layout,
                    MouseMode::Pixels {
                        metrics,
                        origin: PixelCoordinateOrigin::ZeroBased,
                        generation: 19,
                    },
                );
            })
            .unwrap();
        let scrollbar = fractional.detail_scrollbar.as_ref().unwrap();
        assert!(scrollbar.pixel_geometry.is_some());
        assert!(
            (scrollbar.geometry.track_start_row..scrollbar.geometry.track_end_row()).any(|row| {
                terminal
                    .backend()
                    .buffer()
                    .cell((scrollbar.geometry.gutter.x, row))
                    .unwrap()
                    .modifier
                    .contains(Modifier::REVERSED)
            })
        );
    }

    #[test]
    fn collapsed_sections_keep_exact_semantic_markers() {
        let mut app = foldable_app("actual body".to_string());
        app.toggle_detail_section(DetailSectionKind::Actual);
        let document = DetailDocument::from_app(&app);
        let mut layout = DetailLayout::default();
        let viewport = layout.viewport(&document, app.detail_revision(), 80, 20, 0);

        assert!(
            viewport
                .exact_section_visual_rows
                .unwrap()
                .iter()
                .any(|section| section.kind == DetailSectionKind::Actual)
        );
    }

    #[test]
    fn toggles_preserve_scroll_until_existing_render_clamp_applies() {
        let mut app = foldable_app("actual body\n".repeat(1_000));
        app.scroll_detail_down(500);
        let before = app.detail_scroll();

        app.toggle_detail_section(DetailSectionKind::Actual);
        assert_eq!(app.detail_scroll(), before);
        let info = render_info(&app, 80, 20);
        let collapsed_max = info.max_detail_scroll.unwrap();
        assert!(collapsed_max < before);
        app.clamp_detail_scroll(collapsed_max);
        assert_eq!(app.detail_scroll(), collapsed_max);

        app.toggle_detail_section(DetailSectionKind::Actual);
        assert_eq!(app.detail_scroll(), collapsed_max);
    }

    #[test]
    fn expanded_background_count_cannot_publish_after_actual_is_collapsed() {
        let mut app = foldable_app("actual body\n".repeat(3_000));
        let expanded_document = DetailDocument::from_app(&app);
        let mut layout = DetailLayout::default();
        layout.viewport(&expanded_document, app.detail_revision(), 80, 20, 0);
        layout.stage_analysis_command(&expanded_document);
        let crate::tui::detail_layout::DetailAnalysisCommand::Count(request) =
            layout.take_analysis_command().unwrap()
        else {
            panic!("expanded lazy document must stage exact counting");
        };
        let anchor = request.anchor;
        let count = request
            .structure
            .count_chunks(
                &request.snapshot,
                request.identity.layout_width,
                anchor,
                || false,
            )
            .unwrap();
        let stale = crate::tui::detail_layout::DetailCountResult {
            identity: request.identity,
            exact_layout_index: count.exact_layout_index,
            anchor,
            anchor_visual_row: count.anchor_visual_row,
            anchor_row_raw_start: count.anchor_row_raw_start,
        };
        drop(expanded_document);

        app.toggle_detail_section(DetailSectionKind::Actual);
        let collapsed_document = DetailDocument::from_app(&app);
        let collapsed = layout.viewport(&collapsed_document, app.detail_revision(), 80, 20, 0);
        assert!(collapsed.max_scroll.is_some());
        assert!(!layout.apply_count_result(stale));
        let after_stale = layout.viewport(&collapsed_document, app.detail_revision(), 80, 20, 0);
        assert_eq!(after_stale.max_scroll, collapsed.max_scroll);
    }

    #[test]
    fn triangle_headers_use_terminal_cell_width_not_utf8_byte_length() {
        let app = foldable_app("body".to_string());
        let document = DetailDocument::from_app(&app);
        let lines = text_lines(&wrap_detail_document(&document, 8));

        assert!(lines.iter().any(|line| line == "▼ Actual"));
    }

    #[test]
    fn rendering_extremely_small_terminals_does_not_panic() {
        for (width, height) in [(0, 0), (1, 1), (2, 2), (5, 3)] {
            let backend = TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            let app = app();
            let mut detail_layout = DetailLayout::default();

            terminal
                .draw(|frame| {
                    let _ = render(frame, &app, &mut detail_layout);
                })
                .unwrap();
        }
    }
    #[test]
    fn saved_stress_case_is_rendered_after_samples_with_its_own_header() {
        let app = WatchApp::new_with_stress_cases(
            &Contest {
                contest_id: "abc123".to_string(),
                problems: vec![Problem {
                    index: "A".to_string(),
                    title: "Problem A".to_string(),
                    task_id: "abc123_a".to_string(),
                    url: "https://example.invalid/a".to_string(),
                    sample_count: 2,
                }],
            },
            vec![2],
            vec![Some(crate::model::Sample {
                input: "1\n".to_string(),
                output: "2\n".to_string(),
            })],
        )
        .unwrap();

        assert_eq!(
            sample_rows(app.current_problem().unwrap()),
            vec![
                SampleRow::Sample {
                    flat_index: 0,
                    number: 1,
                },
                SampleRow::Sample {
                    flat_index: 1,
                    number: 2,
                },
                SampleRow::Blank,
                SampleRow::StressHeader,
                SampleRow::Stress { flat_index: 2 },
            ]
        );
        assert_eq!(sample_window(5, 4, 2), 3..5);
    }

    #[test]
    fn user_input_rows_are_sorted_selected_and_rendered_without_test_results() {
        let mut app = app_with_user_inputs(
            1,
            UserInputState::loaded(vec![
                PersistedUserInputState {
                    id: 8,
                    content: "eight".to_string(),
                },
                PersistedUserInputState {
                    id: 1,
                    content: "one".to_string(),
                },
                PersistedUserInputState {
                    id: 3,
                    content: "three".to_string(),
                },
            ]),
        );

        assert_eq!(
            sample_rows(app.current_problem().unwrap()),
            vec![
                SampleRow::Sample {
                    flat_index: 0,
                    number: 1,
                },
                SampleRow::Blank,
                SampleRow::UserInputsHeader,
                SampleRow::UserInput {
                    id: 1,
                    number: 1,
                    dirty: false,
                },
                SampleRow::UserInput {
                    id: 3,
                    number: 2,
                    dirty: false,
                },
                SampleRow::UserInput {
                    id: 8,
                    number: 3,
                    dirty: false,
                },
            ]
        );
        assert!(app.next_case());
        let text = samples_text(&app, 20);
        let lines = text_lines(&text);
        assert!(lines.iter().any(|line| line == "> Input 1   ×  "));
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("AC") || line.contains("ms"))
        );
        let selected = text
            .lines
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
                    == "> Input 1   ×  "
            })
            .unwrap();
        assert!(selected.style.add_modifier.contains(Modifier::BOLD));

        assert!(app.next_case());
        assert!(app.next_case());
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8)))
        );
        let lines = text_lines(&samples_text(&app, 20));
        assert!(lines.iter().any(|line| line == "> Input 3   ×  "));
        assert!(!lines.iter().any(|line| line.starts_with("  Input 4")));
    }

    #[test]
    fn delete_button_hides_when_body_cannot_fit_armed_width_without_clipping_label() {
        let mut app = app_with_user_inputs(
            0,
            UserInputState::loaded(vec![PersistedUserInputState {
                id: 7,
                content: "input".to_string(),
            }]),
        );
        for armed in [false, true] {
            if armed {
                app.arm_user_input_delete(7);
            }
            for width in 0..=25 {
                let body = Rect::new(0, 0, width, 3);
                let (text, targets) = samples_content(&app, body);
                let line = text.lines[1].to_string();
                assert!(line.starts_with("> Input 1"));
                let delete = targets
                    .iter()
                    .find(|t| matches!(t.action, CasesRowAction::DeleteUserInput(_)));
                if width < 15 {
                    assert_eq!(line, "> Input 1");
                    assert!(delete.is_none());
                } else {
                    assert_eq!(
                        line,
                        if armed {
                            "> Input 1   ×? "
                        } else {
                            "> Input 1   ×  "
                        }
                    );
                    assert_eq!(delete.unwrap().area, Rect::new(11, 1, 4, 1));
                }
                // Render into a sentinel border to check clipping never wraps or overwrites.
                let mut buffer = ratatui::buffer::Buffer::filled(
                    Rect::new(0, 0, width + 1, 4),
                    ratatui::buffer::Cell::new("#"),
                );
                ratatui::widgets::Widget::render(Paragraph::new(text), body, &mut buffer);
                for y in 0..4 {
                    assert_eq!(buffer[(width, y)].symbol(), "#");
                }
                for x in 0..=width {
                    assert_eq!(buffer[(x, 3)].symbol(), "#");
                }
            }
        }
    }

    #[test]
    fn contiguous_backend_ids_also_render_as_contiguous_display_ordinals() {
        let app = app_with_user_inputs(
            0,
            UserInputState::loaded(
                [1, 2, 3]
                    .into_iter()
                    .map(|id| PersistedUserInputState {
                        id,
                        content: id.to_string(),
                    })
                    .collect(),
            ),
        );
        assert_eq!(
            text_lines(&samples_text(&app, 10)),
            [
                "User Inputs",
                "> Input 1   ×  ",
                "  Input 2   ×  ",
                "  Input 3   ×  "
            ]
        );
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(1)))
        );
    }

    #[test]
    fn dirty_marker_tracks_the_problem_local_edit_target_even_when_another_row_is_selected() {
        let mut app = app_with_user_inputs(
            0,
            UserInputState::loaded(vec![
                PersistedUserInputState {
                    id: 3,
                    content: "original".to_string(),
                },
                PersistedUserInputState {
                    id: 8,
                    content: "other".to_string(),
                },
            ]),
        );
        app.begin_selected_user_input_edit().unwrap();
        assert!(
            !text_lines(&samples_text(&app, 10))
                .iter()
                .any(|line| line.contains('*'))
        );
        assert!(app.edit_user_input_insert("x"));
        assert!(app.next_case());
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8)))
        );
        let lines = text_lines(&samples_text(&app, 10));
        assert!(lines.iter().any(|line| line == "  Input 1 *"));
        assert!(lines.iter().any(|line| line == "> Input 2   ×  "));

        assert!(app.previous_case());
        assert!(app.edit_user_input_backspace());
        assert!(
            !text_lines(&samples_text(&app, 10))
                .iter()
                .any(|line| line.contains('*'))
        );
    }

    fn navigation_test_app(problem_count: usize) -> WatchApp {
        let contest = Contest {
            contest_id: "abc123".to_string(),
            problems: (0..problem_count)
                .map(|offset| {
                    let index = char::from(b'A' + offset as u8);
                    Problem {
                        index: index.to_string(),
                        title: format!("Problem {index}"),
                        task_id: format!("abc123_{index}"),
                        url: format!("https://example.invalid/{index}"),
                        sample_count: 1,
                    }
                })
                .collect(),
        };
        WatchApp::new(&contest, vec![1; problem_count]).unwrap()
    }

    #[test]
    fn sync_notice_renders_on_problem_navigation_without_changing_detail() {
        for (loaded_ids, compact) in [
            (Ok(vec![1, 7]), "! Input 2 removed"),
            (Ok(vec![]), "! 3 inputs removed"),
            (
                Err("permission denied: storage path".to_string()),
                "! Input sync failed",
            ),
            (
                Err("3 User Inputs were removed externally.".to_string()),
                "! Input sync failed",
            ),
        ] {
            let persisted = [1, 3, 7]
                .into_iter()
                .map(|id| PersistedUserInputState {
                    id,
                    content: id.to_string(),
                })
                .collect::<Vec<_>>();
            let mut app = app_with_user_inputs(1, UserInputState::loaded(persisted.clone()));
            let document_before = DetailDocument::from_app(&app)
                .segments()
                .map(|segment| segment.text())
                .collect::<String>();
            let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
            let mut layout = DetailLayout::default();
            let before = render_with_layout(&mut terminal, &app, &mut layout);
            let buffer_before = terminal.backend().buffer().clone();
            let navigation_before = problem_status_line(&app, None);
            assert_eq!(
                buffer_row_text(
                    &buffer_before,
                    before.detail_area.x,
                    before.detail_area.y,
                    usize::from(before.detail_area.width),
                )
                .trim_end(),
                "A - Problem A"
            );

            let loaded = loaded_ids.map(|ids| {
                persisted
                    .iter()
                    .filter(|input| ids.contains(&input.id))
                    .cloned()
                    .collect()
            });
            assert!(app.reconcile_user_input_sync(0, loaded));
            assert_eq!(
                DetailDocument::from_app(&app)
                    .segments()
                    .map(|segment| segment.text())
                    .collect::<String>(),
                document_before
            );
            // Reuse the populated layout and terminal to cover notice-only redraws.
            let after = render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(after.detail_area, before.detail_area);
            assert_eq!(after.max_detail_scroll, before.max_detail_scroll);
            assert_eq!(problem_status_line(&app, None), navigation_before);
            let buffer = terminal.backend().buffer();
            let navigation = buffer_row_text(buffer, 1, 1, 98);
            assert!(navigation.starts_with("A ·  "));
            assert!(navigation.trim_end().ends_with(compact), "{navigation:?}");
            for y in 0..12 {
                if y != 1 {
                    for x in 0..100 {
                        assert_eq!(buffer.cell((x, y)), buffer_before.cell((x, y)));
                    }
                }
            }

            assert!(app.reconcile_user_input_sync(0, Ok(persisted)));
            render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(terminal.backend().buffer(), &buffer_before);
        }
    }

    #[test]
    fn sync_notice_clips_without_overwriting_navigation_or_adding_rows_on_small_terminals() {
        for width in [1, 2, 8, 16, 28, 50, 80] {
            for height in [1, 2, 3, 5, 8, 12] {
                for problem_count in [1, 4] {
                    for samples_pane in [false, true] {
                        let mut app = navigation_test_app(problem_count);
                        if samples_pane {
                            app.toggle_samples_pane();
                        }
                        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                        let mut layout = DetailLayout::default();
                        let before = render_with_layout(&mut terminal, &app, &mut layout);
                        let buffer_before = terminal.backend().buffer().clone();
                        let protected_navigation_end =
                            1 + problem_status_line(&app, None).width() + 2;
                        assert!(app.reconcile_user_input_sync(0, Err("read error".to_string())));
                        let after = render_with_layout(&mut terminal, &app, &mut layout);
                        assert_eq!(after.detail_area, before.detail_area);
                        assert_eq!(after.max_detail_scroll, before.max_detail_scroll);
                        let buffer = terminal.backend().buffer();
                        for y in 0..height {
                            for x in 0..width {
                                let old = buffer_before.cell((x, y)).unwrap();
                                if y != 1
                                    || usize::from(x) < protected_navigation_end
                                    || old.symbol() != " "
                                {
                                    assert_eq!(buffer.cell((x, y)), Some(old));
                                }
                            }
                        }
                        if width == 28 && height == 12 && problem_count == 4 {
                            let navigation = buffer_row_text(buffer, 1, 1, 26);
                            assert_eq!(navigation, "A ·   B ·   C ·   D ·  ! I");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sync_notice_navigation_is_problem_local_and_clears_after_success() {
        let mut app = navigation_test_app(2);
        let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
        let mut layout = DetailLayout::default();
        assert!(app.reconcile_user_input_sync(0, Err("A storage error".to_string())));
        for (problem, has_notice) in [(0, true), (1, false), (0, true)] {
            app.select_problem(problem);
            render_with_layout(&mut terminal, &app, &mut layout);
            let navigation = buffer_row_text(terminal.backend().buffer(), 1, 1, 98);
            assert_eq!(navigation.contains("! Input sync failed"), has_notice);
            assert!(app.problems()[0].user_input_sync_notice.is_some());
        }
        assert!(app.reconcile_user_input_sync(0, Ok(Vec::new())));
        render_with_layout(&mut terminal, &app, &mut layout);
        assert_eq!(
            buffer_row_text(terminal.backend().buffer(), 1, 1, 98).trim_end(),
            "A ·   B ·"
        );
    }

    #[test]
    fn sync_notice_stays_on_problem_navigation_when_detail_scrolls() {
        let mut app = app_with_user_inputs(
            0,
            UserInputState::loaded(vec![PersistedUserInputState {
                id: 7,
                content: "input body\n".repeat(30),
            }]),
        );
        assert!(app.reconcile_user_input_sync(0, Err("read error".to_string())));
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        let mut layout = DetailLayout::default();
        render_with_layout(&mut terminal, &app, &mut layout);
        let navigation_before = buffer_row_text(terminal.backend().buffer(), 1, 1, 78);
        assert!(navigation_before.contains("! Input sync failed"));
        assert!(app.scroll_detail_down(1));
        let info = render_with_layout(&mut terminal, &app, &mut layout);
        assert_eq!(
            buffer_row_text(terminal.backend().buffer(), 1, 1, 78),
            navigation_before
        );
        for y in info.detail_area.y..info.detail_area.bottom() {
            let row = buffer_row_text(
                terminal.backend().buffer(),
                info.detail_area.x,
                y,
                usize::from(info.detail_area.width),
            );
            assert!(!row.contains("! Input sync failed"));
        }
        assert!(
            app.current_problem()
                .unwrap()
                .user_input_sync_notice
                .is_some()
        );
    }

    #[test]
    fn sync_notice_does_not_add_navigation_click_targets_or_change_existing_hitboxes() {
        use crate::tui::terminal::{
            Modifiers, PointerButton, PointerEvent, PointerKind, PointerPosition,
        };
        use crate::tui::{DetailScrollbarDragState, handle_pointer_event_with_mouse_mode};

        let mut app = navigation_test_app(3);
        app.reconcile_user_input_sync(
            0,
            Ok(vec![PersistedUserInputState {
                id: 7,
                content: "input".to_string(),
            }]),
        );
        app.next_case();
        app.toggle_samples_pane();
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        let mut layout = DetailLayout::default();
        let mut drag = DetailScrollbarDragState::default();
        let before = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(!before.user_input_detail_actions.is_empty());
        let target_geometry = |info: &RenderInfo| {
            (
                info.samples_area,
                info.samples_body_area,
                info.new_input_area,
                info.detail_area,
                info.detail_section_headers
                    .iter()
                    .map(|target| (target.kind, target.area))
                    .collect::<Vec<_>>(),
                info.user_input_detail_actions
                    .iter()
                    .map(|target| (target.action, target.area))
                    .collect::<Vec<_>>(),
            )
        };
        let selection = app.case_selection();
        for has_notice in [false, true] {
            if has_notice {
                assert!(app.reconcile_user_input_sync(0, Err("read error".to_string())));
            }
            let info = render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(target_geometry(&info), target_geometry(&before));
            assert_eq!(
                buffer_row_text(terminal.backend().buffer(), 1, 1, 98)
                    .contains("! Input sync failed"),
                has_notice
            );
            // Navigation has no click targets today. Both its labels and the
            // entire notice/gap region must remain inert in the production handler.
            for column in 1..99 {
                assert!(!handle_pointer_event_with_mouse_mode(
                    &mut app,
                    &mut layout,
                    &mut drag,
                    PointerEvent {
                        kind: PointerKind::Down(PointerButton::Left),
                        position: PointerPosition::Cells { column, row: 1 },
                        modifiers: Modifiers::default(),
                        pixel_generation: None,
                    },
                    &info,
                    MouseMode::Cells,
                    None,
                ));
                assert_eq!(app.selected_problem(), Some(0));
                assert_eq!(app.case_selection(), selection);
            }
        }
    }

    #[test]
    fn user_input_load_error_is_a_visible_non_selectable_section() {
        let mut app = app_with_user_inputs(
            0,
            UserInputState::load_error(
                "permission denied: full detail stays out of pane".to_string(),
            ),
        );
        app.toggle_samples_pane();

        assert_eq!(
            sample_rows(app.current_problem().unwrap()),
            vec![SampleRow::UserInputsHeader, SampleRow::UserInputError]
        );
        assert_eq!(
            text_lines(&samples_text(&app, 10)),
            ["User Inputs", "  ! Failed to load"]
        );
        assert_eq!(app.case_selection(), None);
        assert!(render_info(&app, 52, 12).samples_area.is_some());
    }

    #[test]
    fn user_input_only_problem_can_show_the_cases_pane() {
        let mut app = app_with_user_inputs(
            0,
            UserInputState::loaded(vec![PersistedUserInputState {
                id: 3,
                content: "only input".to_string(),
            }]),
        );
        app.toggle_samples_pane();

        let info = render_info(&app, 52, 12);
        assert!(info.samples_area.is_some());
        assert_eq!(
            text_lines(&samples_text(&app, 10)),
            ["User Inputs", "> Input 1   ×  "]
        );
    }

    #[test]
    fn new_input_footer_is_fixed_outside_the_case_window_and_uses_disjoint_hitboxes() {
        let mut app = app_with_user_inputs(30, UserInputState::default());
        app.toggle_samples_pane();
        for _ in 0..25 {
            assert!(app.next_case());
        }

        let (buffer, info) = render_with_pointer_position(&app, None, 80, 14);
        let pane = info.samples_area.expect("Cases pane must be visible");
        let body = info
            .samples_body_area
            .expect("Cases body must be published");
        let action = info
            .new_input_area
            .expect("New Input action must be published");
        assert_eq!(action.y, pane.bottom().saturating_sub(1));
        assert!(body.bottom() <= action.y);
        assert_eq!(action.right(), pane.right().saturating_sub(1));
        assert!(!contains_rect(body, action.x, action.y));
        assert!(!contains_rect(
            action,
            pane.right().saturating_sub(1),
            action.y
        ));
        assert!(
            buffer_row_text(&buffer, action.x, action.y, usize::from(action.width))
                .starts_with("+ New Input")
        );
        assert_eq!(sample_rows(app.current_problem().unwrap()).len(), 30);
        assert_eq!(
            sample_window(30, 25, usize::from(body.height)).len(),
            usize::from(body.height)
        );
    }

    #[test]
    fn new_input_footer_hover_matches_its_click_area_only() {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.toggle_samples_pane();
        let (_, initial) = render_with_pointer_position(&app, None, 80, 12);
        let action = initial.new_input_area.unwrap();
        let pointer = (action.x, action.y);
        let (hovered, hovered_info) = render_with_pointer_position(&app, Some(pointer), 80, 12);
        assert_eq!(hovered.cell(pointer).unwrap().bg, Color::DarkGray);
        assert_eq!(hovered_info.new_input_area, Some(action));

        if action.y > 0 {
            let separator = (action.x, action.y - 1);
            let (not_hovered, _) = render_with_pointer_position(&app, Some(separator), 80, 12);
            assert_ne!(not_hovered.cell(separator).unwrap().bg, Color::DarkGray);
        }
    }

    #[test]
    fn no_cases_still_shows_new_input_and_tiny_case_heights_are_safe() {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.toggle_samples_pane();

        let normal = render_info(&app, 52, 12);
        assert!(normal.samples_area.is_some());
        assert!(normal.new_input_area.is_some());
        assert_eq!(sample_rows(app.current_problem().unwrap()), []);

        for height in 0..=7 {
            let (_, info) = render_with_pointer_position(&app, None, 52, height);
            if let Some(action) = info.new_input_area {
                assert!(action.height <= 1);
                assert!(action.bottom() <= info.samples_area.unwrap().bottom());
            }
        }
    }

    #[test]
    fn persisted_edit_and_editing_cancel_actions_are_separate_from_fold_headers() {
        let mut app = user_input_detail_app();
        let (_, read_only) = render_with_pointer_position(&app, None, 100, 30);
        let edit = read_only.user_input_detail_actions[0];
        assert_eq!(edit.action, UserInputDetailAction::Edit);
        let input_header = read_only
            .detail_section_headers
            .iter()
            .find(|header| header.kind == DetailSectionKind::Input)
            .unwrap();
        assert!(input_header.area.right() <= edit.area.x);
        let (edit_hover, _) =
            render_with_pointer_position(&app, Some((edit.area.x, edit.area.y)), 100, 30);
        assert_eq!(
            edit_hover.cell((edit.area.x, edit.area.y)).unwrap().bg,
            Color::DarkGray
        );

        app.begin_selected_user_input_edit().unwrap();
        let (buffer, editing) = render_with_pointer_position(&app, None, 100, 30);
        assert_eq!(editing.user_input_detail_actions.len(), 3);
        let save = editing.user_input_detail_actions[0];
        let run = editing.user_input_detail_actions[1];
        let cancel = editing.user_input_detail_actions[2];
        assert_eq!(save.action, UserInputDetailAction::Save);
        assert_eq!(run.action, UserInputDetailAction::Run);
        assert_eq!(cancel.action, UserInputDetailAction::Cancel);
        assert!(save.area.right() < cancel.area.x);
        assert!(
            editing
                .detail_section_headers
                .iter()
                .all(|header| header.kind != DetailSectionKind::Input)
        );
        assert!(buffer_symbols(&buffer).contains("Input — Editing"));
        assert!(!buffer_symbols(&buffer).contains("Input — Editing *"));
        assert!(buffer_symbols(&buffer).contains("[Save] [Run] [Cancel]"));
        let (save_hover, _) =
            render_with_pointer_position(&app, Some((save.area.x, save.area.y)), 100, 30);
        assert_eq!(
            save_hover.cell((save.area.x, save.area.y)).unwrap().bg,
            Color::DarkGray
        );
        let (cancel_hover, _) =
            render_with_pointer_position(&app, Some((cancel.area.x, cancel.area.y)), 100, 30);
        assert_eq!(
            cancel_hover
                .cell((cancel.area.x, cancel.area.y))
                .unwrap()
                .bg,
            Color::DarkGray
        );

        assert!(app.edit_user_input_insert("x"));
        let dirty = rendered_buffer_text(&app, 100, 30);
        assert!(dirty.contains("Input — Editing *"));

        for width in 0..=20 {
            let (_, narrow) = render_with_pointer_position(&app, None, width, 8);
            if narrow.user_input_detail_actions.len() == 3 {
                assert!(
                    narrow.user_input_detail_actions[0].area.right()
                        < narrow.user_input_detail_actions[1].area.x
                );
            }
        }
    }

    #[test]
    fn editor_renders_visible_cursor_for_empty_and_exact_multiline_buffers() {
        let mut empty = app_with_user_inputs(0, UserInputState::default());
        empty.begin_new_user_input().unwrap();
        let (empty_buffer, empty_info) = render_with_pointer_position(&empty, None, 80, 20);
        let empty_cursor = empty_info
            .editor_cursor
            .expect("empty editor needs a cursor");
        assert!(
            empty_buffer
                .cell(empty_cursor)
                .unwrap()
                .modifier
                .contains(Modifier::REVERSED)
        );
        assert_eq!(empty.selected_user_input_edit().unwrap().buffer(), "");

        assert!(empty.edit_user_input_insert("a\r\n\n界\n"));
        let (text_buffer, text_info) = render_with_pointer_position(&empty, None, 80, 20);
        let cursor = text_info
            .editor_cursor
            .expect("trailing line needs a cursor");
        assert!(
            text_buffer
                .cell(cursor)
                .unwrap()
                .modifier
                .contains(Modifier::REVERSED)
        );
        assert_eq!(
            empty.selected_user_input_edit().unwrap().buffer(),
            "a\r\n\n界\n"
        );
    }

    #[test]
    fn editor_cursor_requests_vertical_scroll_until_it_is_visible() {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.begin_new_user_input().unwrap();
        let text = (0..80)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        assert!(app.edit_user_input_insert(&text));

        let backend = TestBackend::new(60, 12);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();
        let mut cursor = None;
        for _ in 0..8 {
            let mut info = RenderInfo::default();
            terminal
                .draw(|frame| info = render(frame, &app, &mut layout))
                .unwrap();
            cursor = info.editor_cursor;
            let Some(target) = info.editor_scroll_reconciliation else {
                break;
            };
            assert!(app.reconcile_detail_scroll(target));
        }
        assert!(cursor.is_some());
        assert!(app.detail_scroll() > 0);
    }

    fn settle_editor_cursor_scroll(
        app: &mut WatchApp,
        terminal: &mut Terminal<TestBackend>,
        layout: &mut DetailLayout,
    ) -> RenderInfo {
        for _ in 0..8 {
            let info = render_with_layout(terminal, app, layout);
            let Some(target) = info.editor_scroll_reconciliation else {
                assert!(info.editor_cursor.is_some());
                return info;
            };
            assert!(app.reconcile_detail_scroll(target));
        }
        panic!("editor cursor scroll did not converge");
    }

    #[test]
    fn unicode_soft_wrap_cursor_scroll_converges_and_remains_stable() {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert(&"😀".repeat(400)));

        let backend = TestBackend::new(34, 8);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();

        let eof = settle_editor_cursor_scroll(&mut app, &mut terminal, &mut layout);
        let eof_scroll = app.detail_scroll();
        assert!(eof_scroll > 0);
        assert!(eof.editor_cursor.is_some());
        for _ in 0..3 {
            let stable = render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(stable.editor_scroll_reconciliation, None);
            assert_eq!(app.detail_scroll(), eof_scroll);
            assert!(stable.editor_cursor.is_some());
        }

        assert!(app.edit_user_input_home());
        settle_editor_cursor_scroll(&mut app, &mut terminal, &mut layout);
        let beginning_scroll = app.detail_scroll();
        assert!(beginning_scroll < eof_scroll);

        for _ in 0..200 {
            assert!(app.edit_user_input_right());
        }
        settle_editor_cursor_scroll(&mut app, &mut terminal, &mut layout);
        let middle_scroll = app.detail_scroll();
        assert!(middle_scroll > beginning_scroll && middle_scroll < eof_scroll);
        for _ in 0..3 {
            let stable = render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(stable.editor_scroll_reconciliation, None);
            assert_eq!(app.detail_scroll(), middle_scroll);
        }
    }

    #[test]
    fn lazy_unicode_cursor_uses_exact_count_provenance() {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert(&"😀".repeat(17_000)));

        let backend = TestBackend::new(34, 8);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();
        render_with_layout(&mut terminal, &app, &mut layout);
        let document = DetailDocument::from_app(&app);
        apply_ready_count(&mut layout, &document);

        settle_editor_cursor_scroll(&mut app, &mut terminal, &mut layout);
        let stable_scroll = app.detail_scroll();
        assert!(stable_scroll > 0);
        for _ in 0..3 {
            let stable = render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(stable.editor_scroll_reconciliation, None);
            assert_eq!(app.detail_scroll(), stable_scroll);
            assert!(stable.editor_cursor.is_some());
        }
    }

    #[test]
    fn ascii_soft_wrap_cursor_scroll_still_converges() {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert(&"x".repeat(1_200)));
        let backend = TestBackend::new(34, 8);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();

        settle_editor_cursor_scroll(&mut app, &mut terminal, &mut layout);
        let stable_scroll = app.detail_scroll();
        for _ in 0..3 {
            let stable = render_with_layout(&mut terminal, &app, &mut layout);
            assert_eq!(stable.editor_scroll_reconciliation, None);
            assert_eq!(app.detail_scroll(), stable_scroll);
        }
    }

    fn rendered_editor_cursor_for(content: &str, width: u16) -> (RenderInfo, usize) {
        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert(content));
        let info = render_info(&app, width.saturating_add(2), 20);
        let wrap_width = usize::from(info.detail_area.width);
        (info, wrap_width)
    }

    #[test]
    fn eof_cursor_uses_the_visual_insertion_point_at_wrap_boundaries() {
        let width = 20u16;
        for (content, expected_row_offset, expected_column_offset) in [
            ("x".repeat(usize::from(width.saturating_sub(1))), 0, 19),
            ("x".repeat(usize::from(width)), 1, 0),
            ("x".repeat(usize::from(width.saturating_add(1))), 1, 1),
            (format!("{}\n", "x".repeat(usize::from(width))), 1, 0),
        ] {
            let (info, actual_width) = rendered_editor_cursor_for(&content, width);
            assert_eq!(actual_width, usize::from(width));
            let cursor = info.editor_cursor.unwrap();
            let content_row = info
                .detail_section_headers
                .iter()
                .find(|header| header.kind == DetailSectionKind::Input)
                .map(|header| header.area.y.saturating_add(1))
                .unwrap_or(info.detail_area.y.saturating_add(4));
            assert_eq!(
                cursor.0.saturating_sub(info.detail_area.x),
                expected_column_offset
            );
            assert_eq!(
                cursor.1.saturating_sub(content_row),
                expected_row_offset,
                "content={content:?}, cursor={cursor:?}, detail={:?}",
                info.detail_area
            );
        }

        let unicode = "界".repeat(usize::from(width / 2));
        let (info, actual_width) = rendered_editor_cursor_for(&unicode, width);
        assert_eq!(actual_width, usize::from(width));
        let cursor = info.editor_cursor.unwrap();
        assert_eq!(cursor.0, info.detail_area.x);
        assert_eq!(cursor.1, info.detail_area.y.saturating_add(5));

        let mut app = app_with_user_inputs(0, UserInputState::default());
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert(&"x".repeat(usize::from(width.saturating_sub(1)))));
        let backend = TestBackend::new(width.saturating_add(2), 7);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();
        let settled = settle_editor_cursor_scroll(&mut app, &mut terminal, &mut layout);
        assert_eq!(settled.editor_cursor.unwrap().0, settled.detail_area.x);
        assert_eq!(settled.editor_scroll_reconciliation, None);
    }

    #[test]
    fn draft_only_problem_renders_the_cases_pane_selection_and_input_detail() {
        let draft = "draft first line\r\n\r\ndraft last line\r\n";
        let mut ready = UserInputReadyState::default();
        ready.begin_draft().unwrap();
        ready.edit_mut().unwrap().replace_buffer(draft.to_string());
        let mut app = app_with_user_inputs(0, UserInputState::Ready(ready));

        assert_eq!(app.current_problem().unwrap().sample_cases, 0);
        assert!(app.current_problem().unwrap().saved_stress_case.is_none());
        assert_eq!(app.current_problem().unwrap().total_cases, 0);
        assert!(app.current_problem().unwrap().run.cases.is_empty());
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Draft))
        );
        assert_eq!(
            text_lines(&samples_text(&app, 10)),
            ["User Inputs", "> Draft *"]
        );

        app.toggle_samples_pane();
        assert!(render_info(&app, 80, 16).samples_area.is_some());
        let rendered = rendered_buffer_text(&app, 80, 16);
        assert!(rendered.contains("User Inputs"));
        assert!(rendered.contains("> Draft"));
        assert!(rendered.contains("▼ Input"));
        assert!(rendered.contains("draft first line"));
        assert!(rendered.contains("draft last line"));
        assert_eq!(
            DetailDocument::from_app(&app).section_body(DetailSectionKind::Input),
            Some(draft)
        );
    }

    #[test]
    fn sample_window_keeps_selected_sample_visible() {
        assert_eq!(sample_window(0, 0, 5), 0..0);
        assert_eq!(sample_window(10, 5, 0), 0..0);
        assert_eq!(sample_window(10, 0, 5), 0..5);
        assert_eq!(sample_window(10, 2, 5), 0..5);
        assert_eq!(sample_window(10, 5, 5), 3..8);
        assert_eq!(sample_window(10, 9, 5), 5..10);
        assert_eq!(sample_window(10, 0, 1), 0..1);
        assert_eq!(sample_window(10, 9, 1), 9..10);
    }

    #[test]
    fn sample_window_handles_more_space_than_samples() {
        assert_eq!(sample_window(1, 0, 1), 0..1);
        assert_eq!(sample_window(3, 0, 10), 0..3);
        assert_eq!(sample_window(3, 2, 10), 0..3);
    }

    #[test]
    fn cases_pane_geometry_is_saturating_at_heights_zero_one_and_two() {
        let area = |height| Rect::new(5, 7, 20, height);

        let (body, footer, separator) = cases_pane_areas(area(0));
        assert_eq!(body, Rect::new(5, 7, 19, 0));
        assert_eq!(footer, Rect::new(5, 7, 19, 0));
        assert_eq!(separator, None);

        let (body, footer, separator) = cases_pane_areas(area(1));
        assert_eq!(body, Rect::new(5, 7, 19, 0));
        assert_eq!(footer, Rect::new(5, 7, 19, 1));
        assert_eq!(separator, None);

        let (body, footer, separator) = cases_pane_areas(area(2));
        assert_eq!(body, Rect::new(5, 7, 19, 0));
        assert_eq!(footer, Rect::new(5, 8, 19, 1));
        assert_eq!(separator, Some(Rect::new(5, 7, 19, 1)));
    }

    #[test]
    fn render_info_matches_visible_and_automatically_hidden_samples_layout() {
        let mut app = app();
        app.toggle_samples_pane();

        // outer borderを除いた幅が20 + 30のとき、Samplesは固定幅20で表示される。
        let wide = render_info(&app, 52, 12);
        let samples = wide.samples_area.expect("samples pane should be visible");
        assert_eq!(samples.width, SIDE_PANE_WIDTH);
        assert_eq!(samples.x.saturating_add(samples.width), wide.detail_area.x);
        assert_eq!(samples.y, wide.detail_area.y);
        assert_eq!(samples.height, wide.detail_area.height);
        assert_eq!(wide.detail_area.width, MIN_DETAIL_WIDTH);

        // 1列狭くなるとstateはONのまま、描画だけMinimalへ戻る。
        let narrow = render_info(&app, 51, 12);
        assert!(narrow.samples_area.is_none());
        assert_eq!(narrow.detail_area.x, 1);
        assert_eq!(narrow.detail_area.width, 49);
        assert!(app.samples_pane_enabled());

        // 再び広げると明示的な再toggleなしで再表示される。
        assert!(render_info(&app, 52, 12).samples_area.is_some());

        app.toggle_samples_pane();
        let disabled = render_info(&app, 52, 12);
        assert!(disabled.samples_area.is_none());
        assert_eq!(disabled.detail_area.x, 1);
        assert_eq!(disabled.detail_area.width, 50);
    }

    #[test]
    fn samples_pane_width_changes_preserve_detail_anchor_and_reconcile_scroll() {
        let mut app = large_compile_error_app();
        app.scroll_detail_down(300);
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = DetailLayout::default();

        let disabled = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(disabled.samples_area.is_none());
        {
            let document = DetailDocument::from_app(&app);
            apply_ready_count(&mut layout, &document);
        }
        render_with_layout(&mut terminal, &app, &mut layout);
        let disabled_anchor = layout.last_top_anchor_for_test().unwrap();
        let baseline_scroll = app.detail_scroll();

        app.toggle_samples_pane();
        assert_eq!(app.detail_scroll(), baseline_scroll);
        let enabled = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(enabled.samples_area.is_some());
        assert!(enabled.detail_area.width < disabled.detail_area.width);
        assert!(layout.has_pending_width_anchor_for_test());

        let document = DetailDocument::from_app(&app);
        layout.stage_analysis_command(&document);
        let Some(crate::tui::detail_layout::DetailAnalysisCommand::Count(request)) =
            layout.take_analysis_command()
        else {
            panic!("samples-pane width change must stage anchored count");
        };
        assert_eq!(request.anchor, Some(disabled_anchor));
        let anchor = request.anchor;
        let mut never_cancel = || false;
        let count = request
            .structure
            .count_chunks(
                &request.snapshot,
                request.identity.layout_width,
                anchor,
                &mut never_cancel,
            )
            .unwrap();
        assert!(
            layout.apply_count_result(crate::tui::detail_layout::DetailCountResult {
                identity: request.identity,
                exact_layout_index: count.exact_layout_index,
                anchor,
                anchor_visual_row: count.anchor_visual_row,
                anchor_row_raw_start: count.anchor_row_raw_start,
            })
        );
        let correction = layout.take_scroll_reconciliation().unwrap();
        app.reconcile_detail_scroll(correction);
        render_with_layout(&mut terminal, &app, &mut layout);
        assert!(!layout.has_pending_width_anchor_for_test());

        let reconciled_scroll = app.detail_scroll();
        app.toggle_samples_pane();
        assert_eq!(app.detail_scroll(), reconciled_scroll);
        let disabled_again = render_with_layout(&mut terminal, &app, &mut layout);
        assert!(disabled_again.samples_area.is_none());
        assert!(layout.has_pending_width_anchor_for_test());
    }

    #[test]
    fn detail_wrap_uses_terminal_cell_width() {
        // 全角3文字で6セル。幅6なら1行、4文字目で折り返す。
        let text = wrap_text("あいうえ", 6);

        assert_eq!(text.height(), 2);
        assert_eq!(text_lines(&text), ["あいう", "え"],);
    }

    #[test]
    fn detail_wrap_preserves_explicit_blank_lines() {
        let text = wrap_text("expected\n\nactual\n", 80);

        assert_eq!(text_lines(&text), ["expected", "", "actual", ""]);
    }

    #[test]
    fn detail_wrap_is_safe_for_zero_and_narrow_widths() {
        let zero = wrap_text("abc", 0);
        assert_eq!(zero.height(), 1);

        // 1セル幅に全角文字が来てもgraphemeを壊さず1行として扱う。
        let narrow = wrap_text("あ", 1);
        assert_eq!(narrow.height(), 1);

        // standaloneのzero-width graphemeがwide graphemeから不要に分離されない。
        let zero_width = wrap_text("\u{200b}あ", 1);
        assert_eq!(text_lines(&zero_width), ["\u{200b}あ"]);
    }
    fn text_lines(text: &Text<'_>) -> Vec<String> {
        text.lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }
    #[test]
    fn detail_wraps_ascii_at_terminal_width() {
        let text = wrap_text("123456789", 4);

        assert_eq!(text_lines(&text), ["1234", "5678", "9"],);
    }
    #[test]
    fn detail_wrap_does_not_split_word_when_it_can_move_to_next_line() {
        let text = wrap_text("56 57 58 59", 7);

        assert_eq!(text_lines(&text), ["56 57 ", "58 59"],);
    }

    #[test]
    fn detail_segment_boundaries_are_not_implicit_line_or_token_boundaries() {
        let segments = ["ab", "cd", "\n", "", "\n日本", "語"];
        let document = DetailDocument::from_borrowed_segments(&segments);
        let text = wrap_detail_document(&document, 3);

        assert_eq!(text_lines(&text), ["abc", "d", "", "日", "本", "語"]);
    }

    #[test]
    fn detail_wrap_preserves_whitespace_and_unicode_graphemes() {
        let input = "e\u{301}  👩‍💻 ";
        let text = wrap_text(input, 2);

        assert_eq!(text_lines(&text).concat(), input);
        assert!(text_lines(&text).iter().any(|line| line == "👩‍💻"));
    }

    #[test]
    fn scrollbar_gutter_can_increase_wrapped_height() {
        let input = "1234 5678\nx";
        let full_width = wrap_text(input, 9);
        let with_gutter = wrap_text(input, 8);

        assert_eq!(full_width.height(), 2);
        assert_eq!(max_scroll(full_width.height(), 1), 1);
        assert_eq!(with_gutter.height(), 3);
        assert_eq!(max_scroll(with_gutter.height(), 1), 2);
    }
}
