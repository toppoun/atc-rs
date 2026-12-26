use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::debug_hub::DebugHub;
#[cfg(any(target_os = "macos", windows))]
use super::debug_output::DebugOutput;
use super::debug_values::DebugValues;
use super::debug_view::{DebugDetail, DebugView, SampleId};
use super::detail::DetailSectionKind;
use super::message::{
    RunGeneration, RunId, RunKind, RunRequest, RunTarget, StressEvent, TestEvent,
};
use super::message::{
    SourceRunLifetime, UserInputRunEvent, UserInputRunSnapshot, UserInputRunStartGate,
    UserInputRunStatus, UserInputRunTarget,
};
use crate::language::Language;
use crate::model::{Contest, Sample};
use crate::source_name::SourceName;
use crate::stress::CandidateFailureKind;

/// The source selected for a problem: the file that runs, opens, and appears in the header.
///
/// `path` names a file directly in the Contest directory and its file name is `name`'s.
/// The language is `name`'s; nothing else stores it. `WatchApp` accepts a value only for
/// the problem whose label is `name.index()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceState {
    path: PathBuf,
    name: SourceName,
}

impl SourceState {
    /// `None` when the file name of `path` is not `name`.
    pub(crate) fn new(path: PathBuf, name: SourceName) -> Option<Self> {
        (path.file_name() == Some(OsStr::new(name.file_name()))).then_some(Self { path, name })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn name(&self) -> &SourceName {
        &self.name
    }

    pub fn language(&self) -> Language {
        self.name.language()
    }

    /// The primary source at `path`, whose file stem is taken as the problem label.
    #[cfg(test)]
    pub(crate) fn primary_fixture(path: impl Into<PathBuf>, language: Language) -> Self {
        let path = path.into();
        let index = path
            .file_stem()
            .and_then(OsStr::to_str)
            .expect("fixture source has a UTF-8 file stem")
            .to_owned();
        Self::new(path, SourceName::primary_fixture(&index, language))
            .expect("fixture path names the primary source of its stem")
    }
}

/// What removing a source changed, for the worker commands the caller sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceRemoval {
    pub(crate) target: RunTarget,
    /// The selected source was removed: User Input requests before this revision retire.
    pub(crate) retired_before: Option<u64>,
    /// Whether this view changed.
    pub(crate) changed: bool,
}

mod execution;
mod user_input_delete;
pub use execution::ExecutionState;
mod user_input_run;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputRunState {
    pub run_id: RunId,
    pub snapshot: Arc<UserInputRunSnapshot>,
    /// The source this input ran, or `None` when no source was selected.
    pub(crate) source: Option<SourceName>,
    pub status: UserInputRunStatus,
    pub stdout: Arc<String>,
    pub stderr: Arc<String>,
    pub diagnostic: Option<Arc<String>>,
    pub elapsed: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SavedStressCaseState {
    pub input: Arc<String>,
    pub expected: Arc<String>,
}

impl From<Sample> for SavedStressCaseState {
    fn from(sample: Sample) -> Self {
        Self {
            input: Arc::new(sample.input),
            expected: Arc::new(sample.output),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedUserInputState {
    pub id: u64,
    pub content: String,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInputEditTarget {
    Draft,
    Persisted(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInputSelection {
    Persisted(u64),
    Draft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseSelection {
    Test(usize),
    UserInput(UserInputSelection),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DraftReturnSelection {
    #[default]
    None,
    Sample(usize),
    SavedStress,
    PersistedUserInput(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInputEditState {
    target: UserInputEditTarget,
    buffer: String,
    cursor: usize,
    preferred_column: Option<usize>,
    save_error: Option<Arc<String>>,
    installed_draft_id: Option<u64>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl UserInputEditState {
    pub fn target(&self) -> UserInputEditTarget {
        self.target
    }

    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref().map(String::as_str)
    }

    pub fn replace_buffer(&mut self, buffer: String) {
        self.buffer = buffer;
        self.cursor = self.buffer.len();
        self.preferred_column = None;
        self.save_error = None;
    }

    pub fn insert(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        debug_assert!(self.buffer.is_char_boundary(self.cursor));
        self.buffer.insert_str(self.cursor, text);
        self.cursor = self.cursor.saturating_add(text.len());
        if self.cursor > 0
            && self.buffer.as_bytes().get(self.cursor - 1) == Some(&b'\r')
            && self.buffer.as_bytes().get(self.cursor) == Some(&b'\n')
        {
            self.cursor = self.cursor.saturating_add(1);
        }
        self.preferred_column = None;
        self.save_error = None;
        debug_assert!(self.buffer.is_char_boundary(self.cursor));
        true
    }

    pub fn move_left(&mut self) -> bool {
        if self
            .buffer
            .as_bytes()
            .get(self.cursor.saturating_sub(2)..self.cursor)
            == Some(b"\r\n".as_slice())
        {
            self.cursor = self.cursor.saturating_sub(2);
            self.preferred_column = None;
            debug_assert!(self.buffer.is_char_boundary(self.cursor));
            return true;
        }
        let Some((previous, _)) = self.buffer[..self.cursor].char_indices().next_back() else {
            return false;
        };
        self.cursor = previous;
        self.preferred_column = None;
        debug_assert!(self.buffer.is_char_boundary(self.cursor));
        true
    }

    pub fn move_right(&mut self) -> bool {
        if self
            .buffer
            .as_bytes()
            .get(self.cursor..self.cursor.saturating_add(2))
            == Some(b"\r\n".as_slice())
        {
            self.cursor = self.cursor.saturating_add(2);
            self.preferred_column = None;
            debug_assert!(self.buffer.is_char_boundary(self.cursor));
            return true;
        }
        let Some(character) = self.buffer[self.cursor..].chars().next() else {
            return false;
        };
        self.cursor = self.cursor.saturating_add(character.len_utf8());
        self.preferred_column = None;
        debug_assert!(self.buffer.is_char_boundary(self.cursor));
        true
    }

    pub fn move_home(&mut self) -> bool {
        let start = logical_line_start(&self.buffer, self.cursor);
        if start == self.cursor {
            return false;
        }
        self.cursor = start;
        self.preferred_column = None;
        true
    }

    pub fn move_end(&mut self) -> bool {
        let end = logical_line_end(&self.buffer, self.cursor);
        if end == self.cursor {
            return false;
        }
        self.cursor = end;
        self.preferred_column = None;
        true
    }

    pub fn move_up(&mut self) -> bool {
        let current_start = logical_line_start(&self.buffer, self.cursor);
        if current_start == 0 {
            return false;
        }
        let column = self
            .preferred_column
            .unwrap_or_else(|| self.buffer[current_start..self.cursor].chars().count());
        let previous_newline = current_start.saturating_sub(1);
        let previous_end = previous_newline.saturating_sub(usize::from(
            previous_newline > 0
                && self.buffer.as_bytes().get(previous_newline - 1) == Some(&b'\r'),
        ));
        let previous_start = logical_line_start(&self.buffer, previous_end);
        self.cursor = byte_at_scalar_column(&self.buffer, previous_start, previous_end, column);
        self.preferred_column = Some(column);
        true
    }

    pub fn move_down(&mut self) -> bool {
        let Some(next_newline) = self.buffer[self.cursor..].find('\n') else {
            return false;
        };
        let current_start = logical_line_start(&self.buffer, self.cursor);
        let column = self
            .preferred_column
            .unwrap_or_else(|| self.buffer[current_start..self.cursor].chars().count());
        let next_start = self.cursor.saturating_add(next_newline).saturating_add(1);
        let next_end = logical_line_end(&self.buffer, next_start);
        self.cursor = byte_at_scalar_column(&self.buffer, next_start, next_end, column);
        self.preferred_column = Some(column);
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self
            .buffer
            .as_bytes()
            .get(self.cursor.saturating_sub(2)..self.cursor)
            == Some(b"\r\n".as_slice())
        {
            let start = self.cursor.saturating_sub(2);
            self.buffer.drain(start..self.cursor);
            self.cursor = start;
            self.preferred_column = None;
            self.save_error = None;
            debug_assert!(self.buffer.is_char_boundary(self.cursor));
            return true;
        }
        let Some((previous, _)) = self.buffer[..self.cursor].char_indices().next_back() else {
            return false;
        };
        self.buffer.drain(previous..self.cursor);
        self.cursor = previous;
        self.move_before_crlf_if_between();
        self.preferred_column = None;
        self.save_error = None;
        debug_assert!(self.buffer.is_char_boundary(self.cursor));
        true
    }

    pub fn delete(&mut self) -> bool {
        if self
            .buffer
            .as_bytes()
            .get(self.cursor..self.cursor.saturating_add(2))
            == Some(b"\r\n".as_slice())
        {
            let end = self.cursor.saturating_add(2);
            self.buffer.drain(self.cursor..end);
            self.preferred_column = None;
            self.save_error = None;
            debug_assert!(self.buffer.is_char_boundary(self.cursor));
            return true;
        }
        let Some(character) = self.buffer[self.cursor..].chars().next() else {
            return false;
        };
        let end = self.cursor.saturating_add(character.len_utf8());
        self.buffer.drain(self.cursor..end);
        self.move_before_crlf_if_between();
        self.preferred_column = None;
        self.save_error = None;
        debug_assert!(self.buffer.is_char_boundary(self.cursor));
        true
    }

    fn move_before_crlf_if_between(&mut self) {
        if self.cursor > 0
            && self.buffer.as_bytes().get(self.cursor - 1) == Some(&b'\r')
            && self.buffer.as_bytes().get(self.cursor) == Some(&b'\n')
        {
            self.cursor -= 1;
        }
    }
}

fn logical_line_start(buffer: &str, cursor: usize) -> usize {
    debug_assert!(buffer.is_char_boundary(cursor));
    buffer[..cursor]
        .rfind('\n')
        .map_or(0, |newline| newline.saturating_add(1))
}

fn logical_line_end(buffer: &str, cursor: usize) -> usize {
    debug_assert!(buffer.is_char_boundary(cursor));
    let newline = buffer[cursor..]
        .find('\n')
        .map_or(buffer.len(), |newline| cursor.saturating_add(newline));
    if newline > cursor && buffer.as_bytes().get(newline - 1) == Some(&b'\r') {
        newline - 1
    } else {
        newline
    }
}

fn byte_at_scalar_column(buffer: &str, start: usize, end: usize, column: usize) -> usize {
    debug_assert!(start <= end);
    debug_assert!(buffer.is_char_boundary(start));
    debug_assert!(buffer.is_char_boundary(end));
    buffer[start..end]
        .char_indices()
        .nth(column)
        .map_or(end, |(offset, _)| start.saturating_add(offset))
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInputEditStartError {
    AlreadyEditing,
    PersistedInputNotFound(u64),
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UserInputSaveSnapshot {
    pub(super) problem: usize,
    pub(super) problem_index: String,
    pub(super) target: UserInputEditTarget,
    pub(super) content: String,
    pub(super) baseline: Option<String>,
    pub(super) dirty: bool,
    pub(super) installed_draft_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UserInputSaveTransitionError {
    StaleSnapshot,
    InvalidPersistedSnapshot,
}

impl fmt::Display for UserInputEditStartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyEditing => formatter.write_str("a user input edit is already active"),
            Self::PersistedInputNotFound(id) => {
                write!(formatter, "persisted user input {id} was not found")
            }
            Self::Unavailable => formatter.write_str("User Inputs are unavailable"),
        }
    }
}

impl std::error::Error for UserInputEditStartError {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserInputReadyState {
    persisted: Vec<PersistedUserInputState>,
    edit: Option<UserInputEditState>,
    runs: HashMap<UserInputRunTarget, UserInputRunState>,
    staged_runs: std::collections::BTreeMap<RunId, (UserInputRunState, SourceRunLifetime)>,
    draft_generation: u64,
}

#[cfg_attr(not(test), allow(dead_code))]
impl UserInputReadyState {
    pub(crate) fn new(mut persisted: Vec<PersistedUserInputState>) -> Self {
        persisted.sort_by_key(|input| input.id);
        Self {
            persisted,
            ..Self::default()
        }
    }

    pub fn persisted(&self) -> &[PersistedUserInputState] {
        &self.persisted
    }

    pub fn edit(&self) -> Option<&UserInputEditState> {
        self.edit.as_ref()
    }

    pub fn edit_mut(&mut self) -> Option<&mut UserInputEditState> {
        self.edit.as_mut()
    }

    pub fn begin_draft(&mut self) -> Result<(), UserInputEditStartError> {
        if self.edit.is_some() {
            return Err(UserInputEditStartError::AlreadyEditing);
        }
        self.discard_draft_run();
        self.draft_generation += 1;
        self.edit = Some(UserInputEditState {
            target: UserInputEditTarget::Draft,
            buffer: String::new(),
            cursor: 0,
            preferred_column: None,
            save_error: None,
            installed_draft_id: None,
        });
        Ok(())
    }

    pub fn begin_persisted_edit(&mut self, id: u64) -> Result<(), UserInputEditStartError> {
        if self.edit.is_some() {
            return Err(UserInputEditStartError::AlreadyEditing);
        }
        let content = self
            .persisted
            .iter()
            .find(|input| input.id == id)
            .map(|input| input.content.clone())
            .ok_or(UserInputEditStartError::PersistedInputNotFound(id))?;
        self.edit = Some(UserInputEditState {
            target: UserInputEditTarget::Persisted(id),
            cursor: content.len(),
            buffer: content,
            preferred_column: None,
            save_error: None,
            installed_draft_id: None,
        });
        Ok(())
    }

    pub fn edit_is_dirty(&self) -> Option<bool> {
        let edit = self.edit.as_ref()?;
        Some(match edit.target {
            UserInputEditTarget::Draft => true,
            UserInputEditTarget::Persisted(id) => {
                let persisted = self
                    .persisted
                    .iter()
                    .find(|input| input.id == id)
                    .expect("an active persisted User Input edit must retain its target");
                edit.buffer != persisted.content
            }
        })
    }

    // Runtime persisted content is the edit baseline. While editing, only explicit
    // Save reconciliation advances it; automatic sync must leave it untouched.
    fn edit_baseline(&self) -> Option<&str> {
        let UserInputEditTarget::Persisted(id) = self.edit.as_ref()?.target else {
            return None;
        };
        self.persisted
            .iter()
            .find(|input| input.id == id)
            .map(|input| input.content.as_str())
    }

    fn edit_matches(&self, target: UserInputEditTarget, content: &str) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|edit| edit.target == target && edit.buffer == content)
    }

    fn replace_persisted(&mut self, mut persisted: Vec<PersistedUserInputState>) {
        persisted.sort_by_key(|input| input.id);
        let previous = &self.persisted;
        let keep = |target: UserInputRunTarget| match target {
            UserInputRunTarget::Draft(_) => true,
            UserInputRunTarget::Persisted(id) => {
                let old = previous.iter().find(|input| input.id == id);
                let new = persisted.iter().find(|input| input.id == id);
                old.is_some() && old == new
            }
        };
        self.runs.retain(|target, _| keep(*target));
        self.staged_runs
            .retain(|_, (run, _)| keep(run.snapshot.target));
        self.persisted = persisted;
    }

    pub fn cancel_edit(&mut self) -> bool {
        if let Some(edit) = &self.edit {
            match edit.target {
                UserInputEditTarget::Draft => self.discard_draft_run(),
                UserInputEditTarget::Persisted(id) if self.edit_is_dirty() == Some(true) => {
                    self.remove_runs(UserInputRunTarget::Persisted(id));
                }
                _ => {}
            }
        }
        self.edit.take().is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserInputState {
    Ready(UserInputReadyState),
    Error { message: Arc<String> },
}

impl Default for UserInputState {
    fn default() -> Self {
        Self::Ready(UserInputReadyState::default())
    }
}

#[cfg_attr(not(test), allow(dead_code))]
impl UserInputState {
    pub(crate) fn loaded(persisted: Vec<PersistedUserInputState>) -> Self {
        Self::Ready(UserInputReadyState::new(persisted))
    }

    pub(crate) fn load_error(message: String) -> Self {
        Self::Error {
            message: Arc::new(message),
        }
    }

    pub fn ready(&self) -> Option<&UserInputReadyState> {
        match self {
            Self::Ready(state) => Some(state),
            Self::Error { .. } => None,
        }
    }

    pub fn ready_mut(&mut self) -> Option<&mut UserInputReadyState> {
        match self {
            Self::Ready(state) => Some(state),
            Self::Error { .. } => None,
        }
    }

    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Ready(_) => None,
            Self::Error { message } => Some(message),
        }
    }
}

/// R1: removes from a display projection every result of a source other than `selected`.
///
/// - The sample run of another source is cleared once it has ended. A queued or running
///   attempt stays visible so that it can be followed and cancelled.
/// - A row written by another source's Stress failure is cleared, whichever source the
///   sample run belongs to (also when no sample run exists). A row written by `selected`
///   survives the clearing of another source's run.
/// - The Stress state of another source is cleared once it has ended.
///
/// The saved Stress case's input and expected output are problem-wide and stay.
fn hide_results_of_other_sources(execution: &mut ExecutionState, selected: &SourceName) -> bool {
    let other = |source: Option<&SourceName>| source.is_some_and(|source| source != selected);
    let mut changed = false;
    if other(execution.run.source.as_ref())
        && !matches!(
            execution.run.phase,
            RunPhase::Queued | RunPhase::Compiling | RunPhase::Running
        )
    {
        let own_rows: Vec<_> = execution
            .run
            .cases
            .iter()
            .enumerate()
            .filter(|(_, case)| case.source.as_ref() == Some(selected))
            .map(|(position, case)| (position, case.clone()))
            .collect();
        execution.run = RunState {
            total_cases: execution.total_cases,
            cases: vec![CaseState::default(); execution.total_cases],
            ..RunState::default()
        };
        for (position, case) in own_rows {
            if let Some(slot) = execution.run.cases.get_mut(position) {
                *slot = case;
            }
        }
        changed = true;
    }
    for case in &mut execution.run.cases {
        if other(case.source.as_ref()) {
            *case = CaseState::default();
            changed = true;
        }
    }
    if other(execution.stress.source.as_ref())
        && !matches!(
            execution.stress.phase,
            StressPhase::Queued | StressPhase::Compiling | StressPhase::Running
        )
    {
        execution.stress = StressState::default();
        changed = true;
    }
    changed
}

#[derive(Debug)]
pub struct ProblemState {
    pub index: String,
    pub title: String,
    pub task_id: String,
    pub(super) execution: ExecutionState,
    latest_execution_id: Option<RunId>,
    staged_execution: Option<(RunId, SourceRunLifetime)>,
    own_request_id: Option<RunId>,
    pub(super) run_rejection: Option<(RunId, String)>,
    execution_requeues: u64,
    pub source: Option<SourceState>,
    source_revision: u64,
    user_input_start_gate: UserInputRunStartGate,
    pub stress_setup: StressSetupState,
    #[cfg_attr(not(test), allow(dead_code))]
    pub user_inputs: UserInputState,
    pub user_input_sync_notice: Option<Arc<String>>,
    pub(super) user_input_delete_armed: Option<u64>,
    selection_before_draft: DraftReturnSelection,
    pub detail_mode: DetailMode,
    followed_stress: Option<RunId>,
}

impl std::ops::Deref for ProblemState {
    type Target = ExecutionState;

    fn deref(&self) -> &Self::Target {
        &self.execution
    }
}

impl std::ops::DerefMut for ProblemState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.execution
    }
}

impl ProblemState {
    fn set_detail_mode(&mut self, mode: DetailMode) {
        self.detail_mode = mode;
        self.followed_stress = None;
    }

    /// Results of a source other than the selected one are not displayed (R1): a sample run
    /// or Stress attempt of another source is cleared from this projection once it has
    /// ended. One that is still queued or running stays visible so that it can be followed
    /// and cancelled. The execution store keeps its latest state; no result is kept per source.
    fn hide_results_of_other_sources(&mut self) -> bool {
        let Some(selected) = self.source.as_ref().map(SourceState::name) else {
            return false;
        };
        hide_results_of_other_sources(&mut self.execution, selected)
    }

    /// The file name of `source` when it is not the selected source (also when nothing is
    /// selected), so that an attempt or result of another file is labeled with that file
    /// and never presented as the selected source's.
    pub(crate) fn other_source<'a>(&self, source: Option<&'a SourceName>) -> Option<&'a str> {
        let source = source?;
        (self.source.as_ref().map(SourceState::name) != Some(source)).then(|| source.file_name())
    }

    fn stage_execution(&mut self, request: &RunRequest) {
        self.staged_execution = Some((request.run_id, request.source_lifetime.clone()));
        self.record_request(request.run_id);
        self.execution_requeues = 0;
    }

    fn record_request(&mut self, run_id: RunId) {
        self.own_request_id = Some(run_id);
        self.run_rejection = None;
    }

    fn clear_source_selection(&mut self, revision: u64) {
        self.source = None;
        self.source_revision = revision;
        self.user_input_delete_armed = None;
        self.run_rejection = None;
    }

    fn user_input_selections(&self) -> impl Iterator<Item = CaseSelection> + '_ {
        let ready = self.user_inputs.ready();
        let persisted = ready.into_iter().flat_map(|ready| {
            ready
                .persisted()
                .iter()
                .map(|input| CaseSelection::UserInput(UserInputSelection::Persisted(input.id)))
        });
        let draft = ready
            .and_then(UserInputReadyState::edit)
            .filter(|edit| edit.target() == UserInputEditTarget::Draft)
            .map(|_| CaseSelection::UserInput(UserInputSelection::Draft));

        persisted.chain(draft)
    }

    fn case_selections(&self) -> Vec<CaseSelection> {
        (0..self.total_cases)
            .map(CaseSelection::Test)
            .chain(self.user_input_selections())
            .collect()
    }

    fn first_case_selection(&self) -> Option<CaseSelection> {
        if self.total_cases > 0 {
            Some(CaseSelection::Test(0))
        } else {
            self.user_input_selections().next()
        }
    }

    fn contains_case_selection(&self, selection: CaseSelection) -> bool {
        match selection {
            CaseSelection::Test(index) => index < self.total_cases,
            CaseSelection::UserInput(_) => {
                self.user_input_selections().any(|item| item == selection)
            }
        }
    }

    fn draft_return_selection(&self, selection: Option<CaseSelection>) -> DraftReturnSelection {
        match selection {
            Some(CaseSelection::Test(index)) if index < self.sample_cases => {
                DraftReturnSelection::Sample(index)
            }
            Some(CaseSelection::Test(index))
                if self.saved_stress_case.is_some() && index == self.sample_cases =>
            {
                DraftReturnSelection::SavedStress
            }
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)))
                if self.contains_case_selection(CaseSelection::UserInput(
                    UserInputSelection::Persisted(id),
                )) =>
            {
                DraftReturnSelection::PersistedUserInput(id)
            }
            Some(CaseSelection::Test(_))
            | Some(CaseSelection::UserInput(UserInputSelection::Draft))
            | Some(CaseSelection::UserInput(UserInputSelection::Persisted(_)))
            | None => DraftReturnSelection::None,
        }
    }

    fn resolve_draft_return_selection(
        &self,
        selection: DraftReturnSelection,
    ) -> Option<CaseSelection> {
        match selection {
            DraftReturnSelection::Sample(index) if index < self.sample_cases => {
                Some(CaseSelection::Test(index))
            }
            DraftReturnSelection::SavedStress if self.saved_stress_case.is_some() => {
                Some(CaseSelection::Test(self.sample_cases))
            }
            DraftReturnSelection::PersistedUserInput(id)
                if self.contains_case_selection(CaseSelection::UserInput(
                    UserInputSelection::Persisted(id),
                )) =>
            {
                Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)))
            }
            DraftReturnSelection::None
            | DraftReturnSelection::Sample(_)
            | DraftReturnSelection::SavedStress
            | DraftReturnSelection::PersistedUserInput(_) => None,
        }
    }
}

#[derive(Debug)]
pub struct WatchApp {
    should_quit: bool,
    debug: bool,
    side_pane: SidePaneState,
    shortcut_help_visible: bool,

    run_generation: RunGeneration,
    run_view: Option<super::run_results::RunView>,
    pub(super) workspace_watch_warning: Option<String>,
    pub(super) saved_view_enabled: bool,
    pub(super) saved_view_status: Option<Arc<str>>,
    watch_generation_invalid: bool,
    problems: Vec<ProblemState>,

    selected_problem: usize,
    case_selection: Option<CaseSelection>,

    /// Where the user is in the details, except in those of [`DetailTab::Debug`].
    detail_scroll: usize,
    detail_revision: u64,
    detail_folds: DetailFoldState,

    pending_user_input_runs: VecDeque<RunRequest>,

    /// What was last seen of the debugging, for the screen only.
    debug_view: DebugView,
    #[cfg(any(target_os = "macos", windows))]
    debug_output: DebugOutput,
    /// The tab that is selected, also while there are none.
    detail_tab: DetailTab,
    /// The tab that the details were drawn for last, if there were tabs.
    shown_tab: Option<DetailTab>,
    /// Where the user is in the details of [`DetailTab::Debug`]. Only a new request to debug takes
    /// them back to the start.
    debug_scroll: usize,
    debug_folds: DetailFoldState,
    /// See [`Self::take_entered`].
    entered: bool,
    /// The variables beside the details of that tab. What changes in them changes no details.
    debug_values: DebugValues,
    /// Why a request to debug was refused. The next key takes it away.
    pub(super) debug_notice: Option<String>,
}

/// What the details of the sample that is debugged show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DetailTab {
    /// Its normal test, as ever.
    Test,
    #[default]
    Debug,
}

impl DetailTab {
    pub(super) fn other(self) -> Self {
        match self {
            Self::Test => Self::Debug,
            Self::Debug => Self::Test,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SidePaneState {
    pub(super) enabled: bool,
    pub(super) mode: SidePaneMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SidePaneMode {
    #[default]
    Samples,
    Submissions,
}

impl SidePaneMode {
    fn toggled(self) -> Self {
        match self {
            Self::Samples => Self::Submissions,
            Self::Submissions => Self::Samples,
        }
    }
}

#[cfg(test)]
pub(super) type ProblemStatusMode = SidePaneMode;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DetailFoldState {
    input_collapsed: bool,
    expected_collapsed: bool,
    actual_collapsed: bool,
    stderr_collapsed: bool,
}

impl DetailFoldState {
    pub(super) fn is_collapsed(self, kind: DetailSectionKind) -> bool {
        match kind {
            DetailSectionKind::Input => self.input_collapsed,
            DetailSectionKind::Expected => self.expected_collapsed,
            DetailSectionKind::Actual => self.actual_collapsed,
            DetailSectionKind::Stderr => self.stderr_collapsed,
        }
    }

    fn toggle(&mut self, kind: DetailSectionKind) {
        let collapsed = match kind {
            DetailSectionKind::Input => &mut self.input_collapsed,
            DetailSectionKind::Expected => &mut self.expected_collapsed,
            DetailSectionKind::Actual => &mut self.actual_collapsed,
            DetailSectionKind::Stderr => &mut self.stderr_collapsed,
        };
        *collapsed = !*collapsed;
    }

    fn expand(&mut self, kind: DetailSectionKind) {
        match kind {
            DetailSectionKind::Input => self.input_collapsed = false,
            DetailSectionKind::Expected => self.expected_collapsed = false,
            DetailSectionKind::Actual => self.actual_collapsed = false,
            DetailSectionKind::Stderr => self.stderr_collapsed = false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DisplayedDetailCase {
    problem: usize,
    mode: DetailMode,
    case: Option<DisplayedNormalCase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayedNormalCase {
    Sample(usize),
    SavedStress,
    UserInput(UserInputSelection),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailMode {
    Samples,
    Stress,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StressPhase {
    Idle,
    Queued,
    Compiling,
    Running,
    Failed,
    Finished,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StressSetupState {
    #[default]
    None,
    Required {
        generator_missing: bool,
        brute_missing: bool,
    },
    Initialized,
    Error {
        message: Arc<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StressFailureState {
    pub kind: CandidateFailureKind,
    pub case_number: u64,
    pub seed: u64,
    pub input: Arc<String>,
    pub expected: Arc<String>,
    pub actual: Arc<String>,
    pub stderr: Arc<String>,
    pub candidate_elapsed: Duration,
    pub saved_to: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StressState {
    pub id: Option<RunId>,
    pub phase: StressPhase,
    /// The candidate source of this Stress attempt.
    pub(crate) source: Option<SourceName>,
    pub base_seed: Option<u64>,
    pub case_limit: Option<u64>,
    pub case_number: u64,
    pub seed: Option<u64>,
    pub passed: u64,
    pub elapsed: Duration,
    pub cases_per_second: f64,
    pub failure: Option<StressFailureState>,
    pub error: Option<Arc<String>>,
    pub compile_diagnostics: Option<Arc<String>>,
}

impl Default for StressState {
    fn default() -> Self {
        Self {
            id: None,
            phase: StressPhase::Idle,
            source: None,
            base_seed: None,
            case_limit: None,
            case_number: 0,
            seed: None,
            passed: 0,
            elapsed: Duration::ZERO,
            cases_per_second: 0.0,
            failure: None,
            error: None,
            compile_diagnostics: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    Idle,
    Queued,
    Compiling,
    Running,
    Finished,
    CompileError,
    CompileTimedOut,
    NoSamples,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseVerdict {
    Pending,
    Accepted,
    WrongAnswer,
    RuntimeError,
    TimedOut,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CaseState {
    pub verdict: CaseVerdict,
    pub elapsed: Option<Duration>,
    pub input: Option<Arc<String>>,
    pub expected: Option<Arc<String>>,
    pub actual: Option<Arc<String>>,
    pub stderr: Option<Arc<String>>,
    /// The source that produced this row when it is not the sample run's own result: a Stress
    /// failure writes its verdict, output, and stderr into the saved-case row. `None` means
    /// the row belongs to `RunState::source`. The saved case's input and expected output are
    /// problem-wide and live in `ExecutionState::saved_stress_case`.
    pub(crate) source: Option<SourceName>,
}

impl Default for CaseState {
    fn default() -> Self {
        Self {
            verdict: CaseVerdict::Pending,
            elapsed: None,
            input: None,
            expected: None,
            actual: None,
            stderr: None,
            source: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunState {
    pub id: Option<RunId>,
    pub phase: RunPhase,
    /// The source this sample run tests.
    pub(crate) source: Option<SourceName>,
    pub debug: bool,
    test_run_started: bool,

    pub accepted: usize,
    pub total_cases: usize,
    pub error: Option<Arc<String>>,
    pub warning: Option<Arc<String>>,
    pub compile_diagnostics: Option<Arc<String>>,
    pub cases: Vec<CaseState>,
}

impl Default for RunState {
    fn default() -> Self {
        Self {
            id: None,
            phase: RunPhase::Idle,
            source: None,
            debug: false,
            test_run_started: false,

            accepted: 0,
            total_cases: 0,
            error: None,
            warning: None,
            compile_diagnostics: None,

            cases: Vec::new(),
        }
    }
}

impl RunState {
    pub(crate) fn language(&self) -> Option<Language> {
        self.source.as_ref().map(SourceName::language)
    }
}

impl StressState {
    pub(crate) fn language(&self) -> Option<Language> {
        self.source.as_ref().map(SourceName::language)
    }
}

impl UserInputRunState {
    pub(crate) fn language(&self) -> Option<Language> {
        self.source.as_ref().map(SourceName::language)
    }
}

impl WatchApp {
    pub(crate) fn attach_run_view(&mut self, view: super::run_results::RunView) -> io::Result<()> {
        if view.scope() != self.run_generation.scope() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution view belongs to a different contest generation",
            ));
        }
        view.set_debug(self.debug);
        self.run_view = Some(view);
        self.apply_execution_updates();
        Ok(())
    }

    pub(crate) fn apply_execution_updates(&mut self) -> bool {
        let Some(view) = &self.run_view else {
            return false;
        };
        let updates = view.take_updates();
        let mut changed = false;
        for update in updates {
            changed |= self.apply_execution_update(update);
        }
        changed
    }

    fn apply_execution_update(&mut self, mut update: super::run_results::ExecutionUpdate) -> bool {
        let Some(problem) = self
            .problems
            .iter()
            .position(|state| state.task_id == *update.task_id)
        else {
            return false;
        };
        let previous_case = self.displayed_detail_case();
        let selected_case = self.selected_test_detail_for(problem);
        let displays_samples = self.displays_attempt_detail(problem, DetailMode::Samples);
        let displays_stress = self.displays_attempt_detail(problem, DetailMode::Stress);
        let state = &mut self.problems[problem];
        let displays_saved_stress =
            selected_case == Some(state.sample_cases) && state.saved_stress_case.is_some();
        if update
            .run_id
            .is_some_and(|id| state.latest_execution_id.is_some_and(|latest| id < latest))
        {
            return false;
        }
        let user_inputs = update
            .result
            .as_mut()
            .map(|task| std::mem::take(&mut task.user_inputs))
            .unwrap_or_default();
        let has_user_input_results = !user_inputs.is_empty();
        let user_input_changed = state.apply_user_input_results(update.run_id, user_inputs);
        if has_user_input_results
            && let (Some(view), Some(ready), Some(run_id)) =
                (&self.run_view, state.user_inputs.ready(), update.run_id)
        {
            view.discard_unprojected_user_inputs(&state.task_id, run_id, &ready.runs);
        }
        if state
            .staged_execution
            .as_ref()
            .is_some_and(|(staged, lifetime)| {
                !lifetime.is_retired() && update.run_id.is_none_or(|id| id < *staged)
            })
        {
            if user_input_changed && self.selected_problem == problem {
                self.invalidate_detail();
            }
            return user_input_changed;
        }
        state.staged_execution = None;
        state.latest_execution_id = update.run_id.or(state.latest_execution_id);
        let rejection_cleared = state.run_rejection.as_ref().is_some_and(|(rejected, _)| {
            update.run_id.is_some_and(|accepted| accepted >= *rejected)
        });
        if rejection_cleared {
            state.run_rejection = None;
        }
        let Some(mut result) = update.result else {
            let changed = state.run != RunState::default()
                || state.stress != StressState::default()
                || user_input_changed
                || rejection_cleared;
            state.execution.run = RunState::default();
            state.execution.stress = StressState::default();
            let stopped_following = self.finish_following_stress(problem);
            if changed && self.selected_problem == problem {
                self.invalidate_detail();
            }
            return changed || stopped_following;
        };

        if !result.layout_known {
            // The registered metadata supplies the base count. Until an attempt reads the
            // layout, keep the selection and saved Stress case loaded by this view.
            result.execution.sample_cases = state.sample_cases;
            result.execution.total_cases = state.total_cases;
            result.execution.saved_stress_case = state.saved_stress_case.clone();
            if matches!(
                result.execution.run.phase,
                RunPhase::Queued | RunPhase::Compiling | RunPhase::Running
            ) && !result.execution.run.test_run_started
            {
                result.execution.run.total_cases = state.total_cases;
                result
                    .execution
                    .run
                    .cases
                    .resize_with(state.total_cases, CaseState::default);
            }
        }

        // The store holds the task's latest attempt, which may belong to a source other than
        // the selected one (opened since, or saved elsewhere while this view was detached).
        if let Some(selected) = state.source.as_ref().map(SourceState::name) {
            hide_results_of_other_sources(&mut result.execution, selected);
        }
        let layout_changed = state.sample_cases != result.execution.sample_cases
            || state.total_cases != result.execution.total_cases
            || state.saved_stress_case != result.execution.saved_stress_case;
        let requeued =
            state.run.id == result.execution.run.id && state.execution_requeues < result.requeued;
        let run_changed = state.run != result.execution.run;
        let stress_changed = state.stress != result.execution.stress;
        let detail_case_changed = selected_case
            .is_some_and(|case| state.run.cases.get(case) != result.execution.run.cases.get(case));
        let sample_detail_changed = layout_changed
            || requeued
            || detail_case_changed
            || state.run.phase != result.execution.run.phase
            || state.run.id != result.execution.run.id
            || state.run.error != result.execution.run.error
            || state.run.warning != result.execution.run.warning
            || state.run.compile_diagnostics != result.execution.run.compile_diagnostics;
        let new_stress_failure = state.stress.failure != result.execution.stress.failure
            && result.execution.stress.failure.is_some();
        state.execution = result.execution;
        state.execution_requeues = result.requeued;
        if stress_changed {
            state.stress_setup = StressSetupState::None;
        }
        let stopped_following = self.finish_following_stress(problem);
        if layout_changed && self.selected_problem == problem {
            self.reconcile_case_selection(problem);
        }
        if self.selected_problem == problem {
            let selection_changed = self.displayed_detail_case() != previous_case;
            if selection_changed || (displays_samples && (requeued || layout_changed)) {
                self.reset_detail_scroll();
            }
            if requeued && displays_samples
                || new_stress_failure
                    && (displays_stress || displays_saved_stress || selection_changed)
            {
                self.reset_detail_folds();
            } else {
                self.reset_folds_if_displayed_case_changed(previous_case);
            }
            if selection_changed
                || user_input_changed
                || displays_stress && stress_changed
                || displays_samples && sample_detail_changed
            {
                self.invalidate_detail();
            }
        }
        rejection_cleared
            || run_changed
            || stress_changed
            || layout_changed
            || user_input_changed
            || requeued
            || stopped_following
    }

    pub(crate) fn set_saved_stress_load_error(&mut self, problem: usize, error: String) {
        let Some(state) = self.problems.get_mut(problem) else {
            return;
        };
        state.run.phase = RunPhase::Failed;
        state.run.error = Some(Arc::new(error));
        if self.selected_problem == problem {
            self.invalidate_detail();
        }
    }

    #[cfg(test)]
    pub fn new(contest: &Contest, sample_counts: Vec<usize>) -> io::Result<Self> {
        let stress_cases = vec![None; contest.problems.len()];
        Self::new_with_stress_cases(contest, sample_counts, stress_cases)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new_with_stress_cases(
        contest: &Contest,
        sample_counts: Vec<usize>,
        stress_cases: Vec<Option<Sample>>,
    ) -> io::Result<Self> {
        let user_inputs = vec![UserInputState::default(); contest.problems.len()];
        Self::new_with_session_data(contest, sample_counts, stress_cases, user_inputs)
    }

    pub(crate) fn new_with_session_data(
        contest: &Contest,
        sample_counts: Vec<usize>,
        stress_cases: Vec<Option<Sample>>,
        user_inputs: Vec<UserInputState>,
    ) -> io::Result<Self> {
        Self::new_with_run_generation(
            contest,
            RunGeneration::new(&contest.contest_id),
            sample_counts,
            stress_cases,
            user_inputs,
        )
    }

    pub(crate) fn new_with_run_generation(
        contest: &Contest,
        run_generation: RunGeneration,
        sample_counts: Vec<usize>,
        stress_cases: Vec<Option<Sample>>,
        user_inputs: Vec<UserInputState>,
    ) -> io::Result<Self> {
        if run_generation.scope().contest_id() != contest.contest_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "run scope does not match the contest",
            ));
        }
        if contest.problems.len() != sample_counts.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "problem and sample count lengths differ: {} problems, {} sample counts",
                    contest.problems.len(),
                    sample_counts.len()
                ),
            ));
        }
        if contest.problems.len() != stress_cases.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "problem and stress case lengths differ: {} problems, {} stress cases",
                    contest.problems.len(),
                    stress_cases.len()
                ),
            ));
        }
        if contest.problems.len() != user_inputs.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "problem and user input state lengths differ: {} problems, {} user input states",
                    contest.problems.len(),
                    user_inputs.len()
                ),
            ));
        }

        let problems = contest
            .problems
            .iter()
            .zip(sample_counts)
            .zip(stress_cases)
            .zip(user_inputs)
            .map(|(((problem, sample_cases), stress_case), user_inputs)| {
                let saved_stress_case = stress_case.map(SavedStressCaseState::from);
                let user_input_start_gate = run_generation.source_gate(&problem.task_id);
                ProblemState {
                    index: problem.index.clone(),
                    title: problem.title.clone(),
                    task_id: problem.task_id.clone(),
                    execution: ExecutionState::new(sample_cases, saved_stress_case),
                    latest_execution_id: None,
                    staged_execution: None,
                    own_request_id: None,
                    run_rejection: None,
                    execution_requeues: 0,
                    source: None,
                    source_revision: user_input_start_gate.current(),
                    user_input_start_gate,
                    stress_setup: StressSetupState::None,
                    user_inputs,
                    user_input_sync_notice: None,
                    user_input_delete_armed: None,
                    selection_before_draft: DraftReturnSelection::None,
                    detail_mode: DetailMode::Samples,
                    followed_stress: None,
                }
            })
            .collect::<Vec<_>>();
        let case_selection = problems
            .first()
            .and_then(ProblemState::first_case_selection);

        Ok(Self {
            should_quit: false,
            debug: false,
            side_pane: SidePaneState::default(),
            shortcut_help_visible: false,
            run_generation,
            run_view: None,
            workspace_watch_warning: None,
            saved_view_enabled: false,
            saved_view_status: None,
            watch_generation_invalid: false,
            problems,
            selected_problem: 0,
            case_selection,
            detail_scroll: 0,
            detail_revision: 0,
            detail_folds: DetailFoldState::default(),
            pending_user_input_runs: VecDeque::new(),
            debug_view: DebugView::default(),
            #[cfg(any(target_os = "macos", windows))]
            debug_output: DebugOutput::default(),
            detail_tab: DetailTab::default(),
            shown_tab: None,
            debug_scroll: 0,
            debug_folds: DetailFoldState::default(),
            entered: true,
            debug_values: DebugValues::default(),
            debug_notice: None,
        })
    }

    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    pub fn debug_enabled(&self) -> bool {
        self.debug
    }

    pub(super) fn debug_view(&self) -> &DebugView {
        &self.debug_view
    }

    /// Call it right before each drawing, after the last change of the selection. Returns whether
    /// the screen changes.
    pub(super) fn set_debug_view(&mut self, view: DebugView) -> bool {
        let changed = self.debug_view != view;
        if changed {
            let same_target = self.debug_view.has_target_of(&view);
            self.debug_view = view;
            if self.shown_tab == Some(DetailTab::Debug) && !same_target {
                self.invalidate_detail();
            }
        }
        let shown_tab = self.is_on_debug_target().then_some(self.detail_tab);
        if self.shown_tab == shown_tab {
            return changed;
        }
        // Other details take the place of these.
        self.shown_tab = shown_tab;
        self.invalidate_detail();
        true
    }

    /// The selected tab, whether or not there are any.
    pub(super) fn detail_tab(&self) -> DetailTab {
        self.detail_tab
    }

    /// The tab that the details are for, since the last [`Self::set_debug_view`]. Without tabs they
    /// are as ever.
    pub(super) fn shown_tab(&self) -> Option<DetailTab> {
        self.shown_tab
    }

    /// Returns whether another tab is selected now. Whether there are tabs is not looked at.
    pub(super) fn select_detail_tab(&mut self, tab: DetailTab) -> bool {
        if self.detail_tab == tab {
            return false;
        }
        self.detail_tab = tab;
        self.invalidate_detail();
        true
    }

    /// A request to debug was accepted: its details are shown from their start.
    pub(super) fn debug_requested(&mut self) {
        self.detail_tab = DetailTab::Debug;
        self.debug_scroll = 0;
        self.debug_folds = DetailFoldState::default();
        self.invalidate_detail();
    }

    /// Call it after [`Self::set_debug_view`]. While `later`, the output that is shown stays as it
    /// is. Returns whether the screen changes.
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn read_debug_output(&mut self, hub: &DebugHub, now: Instant, later: bool) -> bool {
        if self.shown_tab != Some(DetailTab::Debug) {
            return false;
        }
        let followed = hub.current().and_then(|current| current.followed);
        let changed = self.debug_output.update(followed, now, later);
        if changed {
            self.invalidate_detail();
        }
        changed
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub(super) fn read_debug_output(&mut self, _: &DebugHub, _: Instant, _: bool) -> bool {
        false
    }

    pub(super) fn debug_values(&self) -> &DebugValues {
        &self.debug_values
    }

    /// For everything but [`Self::toggle_debug_values`], after which the details have another width.
    pub(super) fn debug_values_mut(&mut self) -> &mut DebugValues {
        &mut self.debug_values
    }

    /// Asks for the variables that are visible, and takes those that are there. Call it after
    /// [`Self::set_debug_view`]. Returns whether the screen changes.
    pub(super) fn read_debug_values(&mut self, hub: &DebugHub, now: Instant) -> bool {
        let sample = (self.debug_view.target())
            .filter(|_| self.shown_tab == Some(DetailTab::Debug) && hub.may_have_values());
        self.debug_values.update(sample, hub, now)
    }

    /// Shows the variables, or no longer.
    pub(super) fn toggle_debug_values(&mut self) {
        self.debug_values.toggle();
        self.invalidate_detail();
    }

    /// What the details show in the place of the normal test, on the tab for that.
    pub(super) fn debug_detail(&self) -> Option<DebugDetail<'_>> {
        (self.shown_tab == Some(DetailTab::Debug))
            .then(|| self.debug_view.detail())
            .flatten()
    }

    /// What the run of [`Self::debug_detail`] wrote to stdout and stderr.
    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn debug_output(&self) -> Option<(&str, &str)> {
        self.debug_output.of(self.debug_view.run()?)
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub(super) fn debug_output(&self) -> Option<(&str, &str)> {
        None
    }

    /// Selects the official sample `number` of the problem that is shown, unless its Stress is.
    pub(super) fn select_sample(&mut self, number: usize) -> bool {
        let Some(problem) = self.current_problem() else {
            return false;
        };
        let selection = CaseSelection::Test(number.wrapping_sub(1));
        if !(1..=problem.sample_cases).contains(&number)
            || problem.detail_mode != DetailMode::Samples
            || self.case_selection == Some(selection)
        {
            return false;
        }
        self.disarm_user_input_delete();
        let previous = self.displayed_detail_case();
        self.case_selection = Some(selection);
        self.reset_folds_if_displayed_case_changed(previous);
        self.reset_detail_scroll();
        self.invalidate_detail();
        true
    }

    /// Whether a problem or a source was selected since the last call, other than by a save. At
    /// first one was.
    pub(super) fn take_entered(&mut self) -> bool {
        std::mem::take(&mut self.entered)
    }

    /// The source of `problem` that was used last in this generation of its contest.
    pub(super) fn last_source(&self, problem: usize) -> Option<SourceName> {
        self.problems.get(problem)?.user_input_start_gate.source()
    }

    /// Whether the sample that is debugged, or whose result is shown, is selected.
    pub(super) fn is_on_debug_target(&self) -> bool {
        (self.debug_view.target())
            .is_some_and(|target| SampleId::selected(self).as_ref() == Some(target))
    }

    pub(super) fn shortcut_help_visible(&self) -> bool {
        self.shortcut_help_visible
    }

    pub(super) fn show_shortcut_help(&mut self) {
        self.shortcut_help_visible = true;
    }

    pub(super) fn dismiss_shortcut_help(&mut self) {
        self.shortcut_help_visible = false;
    }

    pub(super) fn side_pane_state(&self) -> SidePaneState {
        self.side_pane
    }

    pub(super) fn set_side_pane_state(&mut self, state: SidePaneState) {
        self.side_pane = state;
    }

    pub(super) fn side_pane_enabled(&self) -> bool {
        self.side_pane.enabled
    }

    pub(super) fn toggle_side_pane(&mut self) {
        self.side_pane.enabled = !self.side_pane.enabled;
    }

    pub(super) fn side_pane_mode(&self) -> SidePaneMode {
        self.side_pane.mode
    }

    pub(super) fn toggle_side_pane_mode(&mut self) {
        self.side_pane.mode = self.side_pane.mode.toggled();
    }

    #[cfg(test)]
    pub fn samples_pane_enabled(&self) -> bool {
        self.side_pane_enabled()
    }

    #[cfg(test)]
    pub fn toggle_samples_pane(&mut self) {
        self.toggle_side_pane();
    }

    #[cfg(test)]
    pub(super) fn problem_status_mode(&self) -> ProblemStatusMode {
        self.side_pane_mode()
    }

    #[cfg(test)]
    pub(super) fn toggle_problem_status_mode(&mut self) {
        self.toggle_side_pane_mode();
    }

    pub fn contest_id(&self) -> &str {
        self.run_generation.scope().contest_id()
    }

    pub(super) fn run_target(&self, problem: usize) -> RunTarget {
        self.run_generation
            .scope()
            .target(&self.problems[problem].task_id)
    }

    pub(super) fn problem_for_run_target(&self, target: &RunTarget) -> Option<usize> {
        if &target.scope != self.run_generation.scope() {
            return None;
        }
        self.problems
            .iter()
            .position(|problem| problem.task_id == target.task_id.as_ref())
    }

    pub fn current_problem(&self) -> Option<&ProblemState> {
        self.problems.get(self.selected_problem)
    }

    pub fn case_selection(&self) -> Option<CaseSelection> {
        self.case_selection
    }

    pub fn selected_test_case(&self) -> Option<usize> {
        match self.case_selection {
            Some(CaseSelection::Test(index)) => Some(index),
            Some(CaseSelection::UserInput(_)) | None => None,
        }
    }

    pub fn selected_user_input(&self) -> Option<UserInputSelection> {
        match self.case_selection {
            Some(CaseSelection::UserInput(selection)) => Some(selection),
            Some(CaseSelection::Test(_)) | None => None,
        }
    }

    pub fn active_user_input_edit(&self) -> Option<&UserInputEditState> {
        self.current_problem()?.user_inputs.ready()?.edit()
    }

    pub fn selected_user_input_edit(&self) -> Option<&UserInputEditState> {
        let selection = self.selected_user_input()?;
        let edit = self.active_user_input_edit()?;
        let matches_selection = matches!(
            (selection, edit.target()),
            (UserInputSelection::Draft, UserInputEditTarget::Draft)
                | (
                    UserInputSelection::Persisted(_),
                    UserInputEditTarget::Persisted(_)
                )
        ) && match (selection, edit.target()) {
            (UserInputSelection::Persisted(selected), UserInputEditTarget::Persisted(target)) => {
                selected == target
            }
            _ => true,
        };
        (self
            .current_problem()
            .is_some_and(|problem| problem.detail_mode == DetailMode::Samples)
            && matches_selection)
            .then_some(edit)
    }

    pub fn user_input_editor_active(&self) -> bool {
        self.selected_user_input_edit().is_some()
    }

    pub fn has_user_input_edits(&self) -> bool {
        self.problems.iter().any(|problem| {
            problem
                .user_inputs
                .ready()
                .is_some_and(|ready| ready.edit().is_some())
        })
    }

    pub(super) fn user_input_save_snapshot(&self) -> Option<UserInputSaveSnapshot> {
        let problem = self.selected_problem()?;
        let problem_state = self.problems.get(problem)?;
        let ready = problem_state.user_inputs.ready()?;
        let edit = self.selected_user_input_edit()?;
        Some(UserInputSaveSnapshot {
            problem,
            problem_index: problem_state.index.clone(),
            target: edit.target,
            content: edit.buffer.clone(),
            baseline: ready.edit_baseline().map(str::to_owned),
            dirty: ready
                .edit_is_dirty()
                .expect("a selected User Input edit must have dirty state"),
            installed_draft_id: edit.installed_draft_id,
        })
    }

    fn user_input_save_snapshot_matches(&self, snapshot: &UserInputSaveSnapshot) -> bool {
        if self.selected_problem() != Some(snapshot.problem) {
            return false;
        }
        let selection_matches = match snapshot.target {
            UserInputEditTarget::Draft => {
                self.selected_user_input() == Some(UserInputSelection::Draft)
            }
            UserInputEditTarget::Persisted(id) => {
                self.selected_user_input() == Some(UserInputSelection::Persisted(id))
            }
        };
        selection_matches
            && self
                .problems
                .get(snapshot.problem)
                .filter(|problem| problem.index == snapshot.problem_index)
                .and_then(|problem| problem.user_inputs.ready())
                .is_some_and(|ready| {
                    ready.edit_matches(snapshot.target, &snapshot.content)
                        && ready.edit_baseline() == snapshot.baseline.as_deref()
                        && ready.edit_is_dirty() == Some(snapshot.dirty)
                        && ready.edit().is_some_and(|edit| {
                            edit.installed_draft_id == snapshot.installed_draft_id
                        })
                })
    }

    pub(super) fn complete_draft_user_input_save(
        &mut self,
        snapshot: &UserInputSaveSnapshot,
        id: u64,
        reloaded: Option<Vec<PersistedUserInputState>>,
    ) -> Result<bool, UserInputSaveTransitionError> {
        if snapshot.target != UserInputEditTarget::Draft
            || !self.user_input_save_snapshot_matches(snapshot)
        {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        }

        let problem = &mut self.problems[snapshot.problem];
        let ready = problem
            .user_inputs
            .ready_mut()
            .expect("a matching User Input snapshot must retain ready state");
        if let Some(reloaded) = reloaded {
            if !reloaded
                .iter()
                .any(|input| input.id == id && input.content == snapshot.content)
            {
                return Err(UserInputSaveTransitionError::InvalidPersistedSnapshot);
            }
            ready.replace_persisted(reloaded);
        } else {
            if ready.persisted.iter().any(|input| input.id == id) {
                return Err(UserInputSaveTransitionError::InvalidPersistedSnapshot);
            }
            ready.persisted.push(PersistedUserInputState {
                id,
                content: snapshot.content.clone(),
            });
            ready.persisted.sort_by_key(|input| input.id);
        }
        ready.discard_draft_run();
        ready.edit = None;
        problem.selection_before_draft = DraftReturnSelection::None;
        self.case_selection = Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)));
        self.detail_folds.expand(DetailSectionKind::Input);
        self.enqueue_user_input_snapshot(
            snapshot.problem,
            UserInputRunTarget::Persisted(id),
            &snapshot.content,
        );
        self.invalidate_detail();
        Ok(true)
    }

    pub(super) fn complete_persisted_user_input_save(
        &mut self,
        snapshot: &UserInputSaveSnapshot,
        reloaded: Option<Vec<PersistedUserInputState>>,
    ) -> Result<bool, UserInputSaveTransitionError> {
        let UserInputEditTarget::Persisted(id) = snapshot.target else {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        };
        if !self.user_input_save_snapshot_matches(snapshot) {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        }

        let ready = self.problems[snapshot.problem]
            .user_inputs
            .ready_mut()
            .expect("a matching User Input snapshot must retain ready state");
        if let Some(reloaded) = reloaded {
            if !reloaded
                .iter()
                .any(|input| input.id == id && input.content == snapshot.content)
            {
                return Err(UserInputSaveTransitionError::InvalidPersistedSnapshot);
            }
            ready.replace_persisted(reloaded);
        } else {
            let persisted = ready
                .persisted
                .iter_mut()
                .find(|input| input.id == id)
                .ok_or(UserInputSaveTransitionError::InvalidPersistedSnapshot)?;
            persisted.content.clone_from(&snapshot.content);
        }
        ready.edit = None;
        self.case_selection = Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)));
        self.detail_folds.expand(DetailSectionKind::Input);
        self.enqueue_user_input_snapshot(
            snapshot.problem,
            UserInputRunTarget::Persisted(id),
            &snapshot.content,
        );
        self.invalidate_detail();
        Ok(true)
    }

    pub(super) fn fail_user_input_save(
        &mut self,
        snapshot: &UserInputSaveSnapshot,
        message: String,
        installed_draft_id: Option<u64>,
    ) -> Result<bool, UserInputSaveTransitionError> {
        if !self.user_input_save_snapshot_matches(snapshot) {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        }
        let edit = self.problems[snapshot.problem]
            .user_inputs
            .ready_mut()
            .and_then(UserInputReadyState::edit_mut)
            .expect("a matching User Input snapshot must retain its editor");
        edit.save_error = Some(Arc::new(message));
        if snapshot.target == UserInputEditTarget::Draft
            && let Some(id) = installed_draft_id
        {
            edit.installed_draft_id = Some(id);
        }
        self.detail_folds.expand(DetailSectionKind::Input);
        self.invalidate_detail();
        Ok(true)
    }

    pub(super) fn reconcile_draft_user_input_install_conflict(
        &mut self,
        snapshot: &UserInputSaveSnapshot,
        id: u64,
        reloaded: Vec<PersistedUserInputState>,
        message: String,
    ) -> Result<bool, UserInputSaveTransitionError> {
        if snapshot.target != UserInputEditTarget::Draft
            || !self.user_input_save_snapshot_matches(snapshot)
        {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        }
        if !reloaded.iter().any(|input| input.id == id) {
            return Err(UserInputSaveTransitionError::InvalidPersistedSnapshot);
        }

        let problem = &mut self.problems[snapshot.problem];
        let ready = problem
            .user_inputs
            .ready_mut()
            .expect("a matching User Input snapshot must retain ready state");
        ready.replace_persisted(reloaded);
        ready.discard_draft_run();
        let edit = ready
            .edit_mut()
            .expect("a matching User Input snapshot must retain its editor");
        edit.target = UserInputEditTarget::Persisted(id);
        edit.installed_draft_id = None;
        edit.save_error = Some(Arc::new(message));
        problem.selection_before_draft = DraftReturnSelection::None;
        self.case_selection = Some(CaseSelection::UserInput(UserInputSelection::Persisted(id)));
        self.detail_folds.expand(DetailSectionKind::Input);
        self.invalidate_detail();
        Ok(true)
    }

    pub(super) fn reconcile_persisted_user_input_save_failure(
        &mut self,
        snapshot: &UserInputSaveSnapshot,
        reloaded: Vec<PersistedUserInputState>,
        message: String,
    ) -> Result<bool, UserInputSaveTransitionError> {
        let UserInputEditTarget::Persisted(id) = snapshot.target else {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        };
        if !self.user_input_save_snapshot_matches(snapshot) {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        }
        if !reloaded.iter().any(|input| input.id == id) {
            return Err(UserInputSaveTransitionError::InvalidPersistedSnapshot);
        }

        let ready = self.problems[snapshot.problem]
            .user_inputs
            .ready_mut()
            .expect("a matching User Input snapshot must retain ready state");
        ready.replace_persisted(reloaded);
        ready
            .edit_mut()
            .expect("a matching User Input snapshot must retain its editor")
            .save_error = Some(Arc::new(message));
        self.detail_folds.expand(DetailSectionKind::Input);
        self.invalidate_detail();
        Ok(true)
    }

    pub(super) fn reconcile_missing_persisted_user_input_save_failure(
        &mut self,
        snapshot: &UserInputSaveSnapshot,
        reloaded: Vec<PersistedUserInputState>,
        message: String,
    ) -> Result<bool, UserInputSaveTransitionError> {
        let UserInputEditTarget::Persisted(id) = snapshot.target else {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        };
        if !self.user_input_save_snapshot_matches(snapshot) {
            return Err(UserInputSaveTransitionError::StaleSnapshot);
        }
        if reloaded.iter().any(|input| input.id == id) {
            return Err(UserInputSaveTransitionError::InvalidPersistedSnapshot);
        }

        let problem = &mut self.problems[snapshot.problem];
        let ready = problem
            .user_inputs
            .ready_mut()
            .expect("a matching User Input snapshot must retain ready state");
        ready.replace_persisted(reloaded);
        let edit = ready
            .edit_mut()
            .expect("a matching User Input snapshot must retain its editor");
        edit.target = UserInputEditTarget::Draft;
        edit.installed_draft_id = None;
        edit.save_error = Some(Arc::new(message));
        ready.discard_draft_run();
        ready.draft_generation += 1;
        problem.selection_before_draft = DraftReturnSelection::None;
        self.case_selection = Some(CaseSelection::UserInput(UserInputSelection::Draft));
        self.detail_folds.expand(DetailSectionKind::Input);
        self.invalidate_detail();
        Ok(true)
    }

    pub fn begin_new_user_input(&mut self) -> Result<bool, UserInputEditStartError> {
        self.disarm_user_input_delete();
        let problem_index = self
            .selected_problem()
            .ok_or(UserInputEditStartError::Unavailable)?;
        let existing_target = self.problems[problem_index]
            .user_inputs
            .ready()
            .ok_or(UserInputEditStartError::Unavailable)?
            .edit()
            .map(UserInputEditState::target);

        match existing_target {
            Some(UserInputEditTarget::Persisted(_)) => {
                return Err(UserInputEditStartError::AlreadyEditing);
            }
            Some(UserInputEditTarget::Draft) => {}
            None => {
                let selection_before_draft =
                    self.problems[problem_index].draft_return_selection(self.case_selection);
                self.problems[problem_index]
                    .user_inputs
                    .ready_mut()
                    .expect("checked ready User Input state must remain ready")
                    .begin_draft()?;
                self.problems[problem_index].selection_before_draft = selection_before_draft;
            }
        }

        let draft = CaseSelection::UserInput(UserInputSelection::Draft);
        let mode_changed = self.problems[problem_index].detail_mode != DetailMode::Samples;
        if self.case_selection == Some(draft) && !mode_changed {
            self.detail_folds.expand(DetailSectionKind::Input);
            return Ok(existing_target.is_none());
        }

        let previous = self.displayed_detail_case();
        self.problems[problem_index].set_detail_mode(DetailMode::Samples);
        self.case_selection = Some(draft);
        self.reset_folds_if_displayed_case_changed(previous);
        self.detail_folds.expand(DetailSectionKind::Input);
        self.reset_detail_scroll();
        self.invalidate_detail();
        Ok(true)
    }

    // Automatic sync must never advance the persisted content used as an active
    // edit's Save baseline, including when that edit is not currently selected.
    pub(super) fn reconcile_user_input_sync(
        &mut self,
        problem: usize,
        loaded: Result<Vec<PersistedUserInputState>, String>,
    ) -> bool {
        let previous = self.displayed_detail_case();
        let Some(state) = self.problems.get_mut(problem) else {
            return false;
        };
        if state
            .user_inputs
            .ready()
            .is_some_and(|ready| ready.edit().is_some())
        {
            return false;
        }

        let mut fallback_position = None;
        let mut cache_changed = false;
        let notice = match loaded {
            Ok(mut persisted) => {
                persisted.sort_by_key(|input| input.id);
                let old = state
                    .user_inputs
                    .ready()
                    .map(|ready| ready.persisted())
                    .unwrap_or(&[]);
                // Capture packed ordinals from the pre-sync cache, never from IDs.
                let removed: Vec<_> = old
                    .iter()
                    .enumerate()
                    .filter(|(_, input)| {
                        persisted
                            .binary_search_by_key(&input.id, |input| input.id)
                            .is_err()
                    })
                    .map(|(position, _)| position)
                    .collect();
                if self.selected_problem == problem
                    && let Some(CaseSelection::UserInput(UserInputSelection::Persisted(id))) =
                        self.case_selection
                    && persisted
                        .binary_search_by_key(&id, |input| input.id)
                        .is_err()
                {
                    fallback_position = old.iter().position(|input| input.id == id);
                }
                let notice = match removed.as_slice() {
                    [] => None,
                    [position] => Some(Arc::new(format!(
                        "User Input {} was removed externally.",
                        position + 1
                    ))),
                    _ => Some(Arc::new(format!(
                        "{} User Inputs were removed externally.",
                        removed.len()
                    ))),
                };
                cache_changed = state.user_inputs.ready().is_none() || old != persisted;
                if cache_changed {
                    if let Some(ready) = state.user_inputs.ready_mut() {
                        ready.replace_persisted(persisted);
                    } else {
                        state.user_inputs = UserInputState::loaded(persisted);
                    }
                }
                notice
            }
            Err(error) => Some(Arc::new(format!("Could not refresh User Inputs: {error}"))),
        };
        if !cache_changed && state.user_input_sync_notice == notice {
            return false;
        }
        state.user_input_sync_notice = notice;
        if state.user_input_delete_armed.is_some_and(|id| {
            !state.contains_case_selection(CaseSelection::UserInput(UserInputSelection::Persisted(
                id,
            )))
        }) {
            state.user_input_delete_armed = None;
        }
        if self.selected_problem == problem {
            self.reconcile_user_input_selection(problem, fallback_position);
            self.reset_folds_if_displayed_case_changed(previous);
            self.reset_detail_scroll();
            self.invalidate_detail();
        }
        true
    }

    // Controller must successfully sync before calling this pure edit transition.
    pub(super) fn begin_selected_user_input_edit(
        &mut self,
    ) -> Result<bool, UserInputEditStartError> {
        self.disarm_user_input_delete();
        let UserInputSelection::Persisted(id) = self
            .selected_user_input()
            .ok_or(UserInputEditStartError::Unavailable)?
        else {
            return Err(UserInputEditStartError::Unavailable);
        };
        let problem_index = self
            .selected_problem()
            .ok_or(UserInputEditStartError::Unavailable)?;
        self.problems[problem_index]
            .user_inputs
            .ready_mut()
            .ok_or(UserInputEditStartError::Unavailable)?
            .begin_persisted_edit(id)?;
        self.detail_folds.expand(DetailSectionKind::Input);
        self.invalidate_detail();
        Ok(true)
    }

    pub fn cancel_user_input_edit(&mut self) -> bool {
        self.disarm_user_input_delete();
        let Some(problem_index) = self.selected_problem() else {
            return false;
        };
        let Some(target) = self.problems[problem_index]
            .user_inputs
            .ready()
            .and_then(UserInputReadyState::edit)
            .map(UserInputEditState::target)
        else {
            return false;
        };
        let previous = self.displayed_detail_case();
        let cancelled = self.problems[problem_index]
            .user_inputs
            .ready_mut()
            .is_some_and(UserInputReadyState::cancel_edit);
        if !cancelled {
            return false;
        }

        if target == UserInputEditTarget::Draft {
            let return_selection =
                std::mem::take(&mut self.problems[problem_index].selection_before_draft);
            self.case_selection =
                self.problems[problem_index].resolve_draft_return_selection(return_selection);
            self.reconcile_case_selection(problem_index);
            self.reset_folds_if_displayed_case_changed(previous);
            self.reset_detail_scroll();
        }
        self.detail_folds.expand(DetailSectionKind::Input);
        self.invalidate_detail();
        true
    }

    pub fn edit_user_input_insert(&mut self, text: &str) -> bool {
        let changed = self
            .selected_user_input_edit_mut()
            .is_some_and(|edit| edit.insert(text));
        if changed {
            self.clear_selected_user_input_run();
            self.invalidate_detail();
        }
        changed
    }

    pub fn edit_user_input_backspace(&mut self) -> bool {
        let changed = self
            .selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::backspace);
        if changed {
            self.clear_selected_user_input_run();
            self.invalidate_detail();
        }
        changed
    }

    pub fn edit_user_input_delete(&mut self) -> bool {
        let changed = self
            .selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::delete);
        if changed {
            self.clear_selected_user_input_run();
            self.invalidate_detail();
        }
        changed
    }

    pub fn edit_user_input_left(&mut self) -> bool {
        self.selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::move_left)
    }

    pub fn edit_user_input_right(&mut self) -> bool {
        self.selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::move_right)
    }

    pub fn edit_user_input_up(&mut self) -> bool {
        self.selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::move_up)
    }

    pub fn edit_user_input_down(&mut self) -> bool {
        self.selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::move_down)
    }

    pub fn edit_user_input_home(&mut self) -> bool {
        self.selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::move_home)
    }

    pub fn edit_user_input_end(&mut self) -> bool {
        self.selected_user_input_edit_mut()
            .is_some_and(UserInputEditState::move_end)
    }

    fn selected_user_input_edit_mut(&mut self) -> Option<&mut UserInputEditState> {
        if !self.user_input_editor_active() {
            return None;
        }
        let problem = self.problems.get_mut(self.selected_problem)?;
        problem.user_inputs.ready_mut()?.edit_mut()
    }

    #[cfg(test)]
    pub fn selected_case(&self) -> usize {
        self.selected_test_case().unwrap_or(0)
    }

    pub fn selected_problem(&self) -> Option<usize> {
        if self.problems.is_empty() {
            None
        } else {
            Some(self.selected_problem)
        }
    }

    pub fn detail_scroll(&self) -> usize {
        match self.shown_tab {
            Some(DetailTab::Debug) => self.debug_scroll,
            _ => self.detail_scroll,
        }
    }

    fn shown_scroll_mut(&mut self) -> &mut usize {
        match self.shown_tab {
            Some(DetailTab::Debug) => &mut self.debug_scroll,
            _ => &mut self.detail_scroll,
        }
    }

    pub(super) fn detail_revision(&self) -> u64 {
        self.detail_revision
    }

    pub(super) fn detail_fold_state(&self) -> DetailFoldState {
        match self.shown_tab {
            Some(DetailTab::Debug) => self.debug_folds,
            _ => self.detail_folds,
        }
    }

    pub(super) fn toggle_detail_section(&mut self, kind: DetailSectionKind) {
        if kind == DetailSectionKind::Input && self.user_input_editor_active() {
            return;
        }
        match self.shown_tab {
            Some(DetailTab::Debug) => self.debug_folds.toggle(kind),
            _ => self.detail_folds.toggle(kind),
        }
        self.invalidate_detail();
    }

    pub(super) fn invalidate_detail_animation(&mut self) {
        self.invalidate_detail();
    }

    #[cfg(test)]
    pub fn scroll_detail_up(&mut self, lines: usize) -> bool {
        self.set_detail_scroll_from_user(self.detail_scroll().saturating_sub(lines))
    }

    #[cfg(test)]
    pub fn scroll_detail_down(&mut self, lines: usize) -> bool {
        self.set_detail_scroll_from_user(self.detail_scroll().saturating_add(lines))
    }

    pub(super) fn set_detail_scroll_from_user(&mut self, absolute_row: usize) -> bool {
        std::mem::replace(self.shown_scroll_mut(), absolute_row) != absolute_row
    }

    pub fn clamp_detail_scroll(&mut self, max: usize) {
        let scroll = self.shown_scroll_mut();
        *scroll = (*scroll).min(max);
    }

    pub(super) fn reconcile_detail_scroll(&mut self, absolute_row: usize) -> bool {
        std::mem::replace(self.shown_scroll_mut(), absolute_row) != absolute_row
    }

    /// Not those of [`DetailTab::Debug`]: nothing that happens to the normal tests or to the
    /// selection moves them.
    fn reset_detail_scroll(&mut self) {
        self.detail_scroll = 0;
    }

    fn invalidate_detail(&mut self) {
        self.detail_revision = self.detail_revision.wrapping_add(1);
    }

    fn displayed_detail_case(&self) -> Option<DisplayedDetailCase> {
        let problem = self.current_problem()?;
        let case = if problem.detail_mode == DetailMode::Samples {
            match self.case_selection {
                Some(CaseSelection::Test(index)) if index < problem.sample_cases => {
                    Some(DisplayedNormalCase::Sample(index))
                }
                Some(CaseSelection::Test(index))
                    if problem.saved_stress_case.is_some() && index == problem.sample_cases =>
                {
                    Some(DisplayedNormalCase::SavedStress)
                }
                Some(CaseSelection::UserInput(selection)) => {
                    Some(DisplayedNormalCase::UserInput(selection))
                }
                Some(CaseSelection::Test(_)) | None => None,
            }
        } else {
            None
        };
        Some(DisplayedDetailCase {
            problem: self.selected_problem,
            mode: problem.detail_mode,
            case,
        })
    }

    fn reset_detail_folds(&mut self) {
        self.detail_folds = DetailFoldState::default();
    }

    fn reset_folds_if_displayed_case_changed(&mut self, previous: Option<DisplayedDetailCase>) {
        if self.displayed_detail_case() != previous {
            self.reset_detail_folds();
        }
    }

    fn selected_test_detail_for(&self, problem: usize) -> Option<usize> {
        (self.selected_problem == problem
            && self
                .problems
                .get(problem)
                .is_some_and(|problem| problem.detail_mode == DetailMode::Samples))
        .then(|| self.selected_test_case())
        .flatten()
    }

    fn displays_attempt_detail(&self, problem: usize, mode: DetailMode) -> bool {
        self.selected_problem == problem
            && self
                .problems
                .get(problem)
                .is_some_and(|state| state.detail_mode == mode)
            && (mode == DetailMode::Stress || self.selected_user_input().is_none())
    }

    fn reconcile_case_selection(&mut self, problem: usize) {
        if self.selected_problem != problem {
            return;
        }
        let Some(problem) = self.problems.get(problem) else {
            self.case_selection = None;
            return;
        };
        if self
            .case_selection
            .is_some_and(|selection| problem.contains_case_selection(selection))
        {
            return;
        }
        self.case_selection = problem.first_case_selection();
    }

    fn finish_following_stress(&mut self, problem: usize) -> bool {
        let state = &mut self.problems[problem];
        let Some(followed) = state.followed_stress else {
            return false;
        };
        if state.stress.id == Some(followed) {
            if matches!(
                state.stress.phase,
                StressPhase::Queued | StressPhase::Compiling | StressPhase::Running
            ) {
                return false;
            }
            if state.source.is_none() || state.other_source(state.stress.source.as_ref()).is_none()
            {
                state.followed_stress = None;
                return false;
            }
        }
        state.set_detail_mode(DetailMode::Samples);
        if self.selected_problem == problem {
            self.reconcile_case_selection(problem);
            self.reset_detail_scroll();
            self.reset_detail_folds();
            self.invalidate_detail();
        }
        true
    }

    pub fn quit(&mut self) {
        self.should_quit = true;
    }

    pub fn toggle_debug(&mut self) {
        self.debug = !self.debug;
        if let Some(view) = &self.run_view {
            view.set_debug(self.debug);
        }
    }

    pub fn current_source_language(&self) -> Option<Language> {
        self.current_problem()?
            .source
            .as_ref()
            .map(SourceState::language)
    }

    pub fn stress_setup_required(&self, problem: usize) -> bool {
        self.problems.get(problem).is_some_and(|problem| {
            matches!(&problem.stress_setup, StressSetupState::Required { .. })
        })
    }

    pub fn set_stress_setup_required(
        &mut self,
        problem: usize,
        generator_missing: bool,
        brute_missing: bool,
    ) -> bool {
        self.set_stress_setup_state(
            problem,
            StressSetupState::Required {
                generator_missing,
                brute_missing,
            },
        )
    }

    pub fn set_stress_setup_initialized(&mut self, problem: usize) -> bool {
        self.set_stress_setup_state(problem, StressSetupState::Initialized)
    }

    pub fn set_stress_setup_error(&mut self, problem: usize, message: String) -> bool {
        self.set_stress_setup_state(
            problem,
            StressSetupState::Error {
                message: Arc::new(message),
            },
        )
    }

    pub fn clear_stress_setup(&mut self, problem: usize) -> bool {
        let Some(problem_state) = self.problems.get_mut(problem) else {
            return false;
        };
        if problem_state.stress_setup == StressSetupState::None {
            return false;
        }

        problem_state.stress_setup = StressSetupState::None;
        if self.selected_problem == problem {
            self.reset_detail_scroll();
            self.reset_detail_folds();
            self.invalidate_detail();
        }
        true
    }

    fn set_stress_setup_state(&mut self, problem: usize, state: StressSetupState) -> bool {
        let Some(problem_state) = self.problems.get_mut(problem) else {
            return false;
        };
        let changed =
            problem_state.detail_mode != DetailMode::Stress || problem_state.stress_setup != state;
        if !changed {
            return false;
        }

        problem_state.set_detail_mode(DetailMode::Stress);
        problem_state.stress_setup = state;
        if self.selected_problem == problem {
            self.reset_detail_scroll();
            self.reset_detail_folds();
            self.invalidate_detail();
        }
        true
    }

    pub fn select_problem(&mut self, index: usize) -> bool {
        if index >= self.problems.len() || index == self.selected_problem {
            return false;
        }

        self.disarm_user_input_delete();
        self.entered = true;
        let previous_detail_case = self.displayed_detail_case();
        self.selected_problem = index;
        self.case_selection = self.problems[index].first_case_selection();
        self.reset_folds_if_displayed_case_changed(previous_detail_case);
        self.reset_detail_scroll();
        self.invalidate_detail();
        true
    }

    pub fn next_problem(&mut self) -> bool {
        if self.problems.is_empty() {
            self.selected_problem = 0;
            self.case_selection = None;
            return false;
        }

        let next = (self.selected_problem + 1) % self.problems.len();
        self.select_problem(next)
    }

    pub fn previous_problem(&mut self) -> bool {
        if self.problems.is_empty() {
            self.selected_problem = 0;
            self.case_selection = None;
            return false;
        }

        let previous = if self.selected_problem == 0 {
            self.problems.len() - 1
        } else {
            self.selected_problem - 1
        };
        self.select_problem(previous)
    }

    pub fn next_case(&mut self) -> bool {
        let Some(problem) = self.current_problem() else {
            self.case_selection = None;
            return false;
        };
        let selections = problem.case_selections();
        let Some(next) = self
            .case_selection
            .and_then(|selected| selections.iter().position(|item| *item == selected))
            .map(|index| selections[(index + 1) % selections.len()])
            .or_else(|| selections.first().copied())
        else {
            self.case_selection = None;
            return false;
        };
        let mode_changed = self.problems[self.selected_problem].detail_mode != DetailMode::Samples;
        if Some(next) == self.case_selection && !mode_changed {
            return false;
        }
        self.disarm_user_input_delete();
        let previous_detail_case = self.displayed_detail_case();
        self.problems[self.selected_problem].set_detail_mode(DetailMode::Samples);
        self.case_selection = Some(next);
        self.reset_folds_if_displayed_case_changed(previous_detail_case);
        self.reset_detail_scroll();
        self.invalidate_detail();
        true
    }

    pub fn previous_case(&mut self) -> bool {
        let Some(problem) = self.current_problem() else {
            self.case_selection = None;
            return false;
        };
        let selections = problem.case_selections();
        let Some(previous) = self
            .case_selection
            .and_then(|selected| selections.iter().position(|item| *item == selected))
            .map(|index| selections[(index + selections.len() - 1) % selections.len()])
            .or_else(|| selections.last().copied())
        else {
            self.case_selection = None;
            return false;
        };
        let mode_changed = self.problems[self.selected_problem].detail_mode != DetailMode::Samples;
        if Some(previous) == self.case_selection && !mode_changed {
            return false;
        }
        self.disarm_user_input_delete();
        let previous_detail_case = self.displayed_detail_case();
        self.problems[self.selected_problem].set_detail_mode(DetailMode::Samples);
        self.case_selection = Some(previous);
        self.reset_folds_if_displayed_case_changed(previous_detail_case);
        self.reset_detail_scroll();
        self.invalidate_detail();
        true
    }
    /// A save of `source`. It becomes the problem's selected source with a new source
    /// revision, even when it was selected already, and the caller queues its sample run.
    /// Saves are recorded only here and in `workspace_source`; opening a file is
    /// `source_opened` and never counts as a save.
    pub fn source_saved(&mut self, problem: usize, source: SourceState) -> bool {
        self.set_source(problem, source, true)
    }

    /// Opening `source` selects it without running it.
    pub fn source_opened(&mut self, problem: usize, source: SourceState) -> bool {
        self.entered = true;
        self.set_source(problem, source, false)
    }

    /// Test fixture: a save of the primary source at `path` (its stem is the label).
    #[cfg(test)]
    pub fn source_changed(&mut self, problem: usize, path: PathBuf, language: Language) -> bool {
        let source = self.primary_source_fixture(problem, path, language);
        self.source_saved(problem, source)
    }

    /// Test fixture: opening the primary source at `path` (its stem is the label).
    #[cfg(test)]
    pub fn select_source(&mut self, problem: usize, path: PathBuf, language: Language) -> bool {
        let source = self.primary_source_fixture(problem, path, language);
        self.source_opened(problem, source)
    }

    /// A fixture must name the problem it is given; only an out-of-range problem may be
    /// used to check refusal.
    #[cfg(test)]
    fn primary_source_fixture(
        &self,
        problem: usize,
        path: PathBuf,
        language: Language,
    ) -> SourceState {
        let source = SourceState::primary_fixture(path, language);
        if let Some(state) = self.problems.get(problem) {
            assert_eq!(
                source.name.index(),
                state.index,
                "fixture source does not belong to the problem"
            );
        }
        source
    }

    /// `name` at `path` was removed or stopped being runnable. Four things are decided apart,
    /// each by comparing source names:
    ///
    /// - the selection is cleared only if `name` at `path` is the selected source (its User
    ///   Input requests are retired through the start gate);
    /// - an active Stress is cancelled only if it runs `name`;
    /// - the sample run and rows of `name` are invalidated, and its ended Stress is cleared,
    ///   in this view and in the execution store, so they do not come back on a later update;
    /// - attempts and results of other sources, the case layout, and the saved Stress case
    ///   stay. Nothing falls back to another source.
    ///
    /// `None` when `name` is not a source of `problem`.
    pub fn source_removed(
        &mut self,
        problem: usize,
        path: &Path,
        name: &SourceName,
    ) -> Option<SourceRemoval> {
        let state = self.problems.get(problem)?;
        if state.index != name.index() {
            return None;
        }
        let target = self.run_target(problem);
        let state = &mut self.problems[problem];
        let selected = state
            .source
            .as_ref()
            .is_some_and(|source| source.path == path && source.name == *name);
        let retired_before = selected
            .then(|| state.user_input_start_gate.remove_source(name))
            .flatten();
        if let Some(view) = &self.run_view {
            view.source_removed(&self.run_generation, &target, name);
        } else {
            self.run_generation.retire_source(&target, name);
        }
        let mut changed = self.clear_removed_source(problem, &target, name, retired_before);
        if retired_before.is_some() {
            changed |= self.reproject_execution(problem);
        }
        Some(SourceRemoval {
            target,
            retired_before,
            changed,
        })
    }

    /// Apply the removal to this view, including requests it had staged before admission.
    fn clear_removed_source(
        &mut self,
        problem: usize,
        target: &RunTarget,
        removed: &SourceName,
        revision: Option<u64>,
    ) -> bool {
        let state = &mut self.problems[problem];
        let mut changed = state.execution.source_removed(removed);
        if state
            .staged_execution
            .as_ref()
            .is_some_and(|(_, lifetime)| lifetime.is_retired())
        {
            state.staged_execution = None;
        }
        if let Some(revision) = revision {
            state.clear_source_selection(revision);
            changed = true;
        }
        if let Some(ready) = state.user_inputs.ready_mut() {
            changed |= ready.retain_runs(|run| run.source.as_ref() != Some(removed));
        }
        self.pending_user_input_runs
            .retain(|request| &request.target != target || &request.source != removed);
        let stopped_following = self.finish_following_stress(problem);
        if changed && !stopped_following {
            self.invalidate_detail();
        }
        changed || stopped_following
    }

    pub(super) fn workspace_source(
        &mut self,
        target: RunTarget,
        revision: u64,
        path: PathBuf,
        name: SourceName,
    ) -> bool {
        if self.watch_generation_invalid {
            return false;
        }
        let Some(problem) = self.problem_for_run_target(&target) else {
            return false;
        };
        let state = &mut self.problems[problem];
        if revision != state.user_input_start_gate.current() || revision <= state.source_revision {
            return false;
        }
        let Some(source) =
            SourceState::new(path, name).filter(|source| source.name.index() == state.index)
        else {
            return false;
        };
        state.source = Some(source);
        state.source_revision = revision;
        state.user_input_delete_armed = None;
        state.run_rejection = None;
        if let Some(ready) = state.user_inputs.ready_mut() {
            ready.clear_runs();
        }
        state.hide_results_of_other_sources();
        self.finish_following_stress(problem);
        self.invalidate_detail();
        true
    }

    pub(super) fn workspace_source_removed(
        &mut self,
        target: RunTarget,
        revision: u64,
        name: SourceName,
    ) -> bool {
        let Some(problem) = self.problem_for_run_target(&target) else {
            return false;
        };
        let state = &self.problems[problem];
        if self.watch_generation_invalid
            || revision != state.user_input_start_gate.current()
            || revision <= state.source_revision
        {
            return false;
        }
        self.problems[problem].clear_source_selection(revision);
        self.pending_user_input_runs.retain(|request| {
            request.target != target
                || request.source != name
                || !request.source_lifetime.is_retired()
        });
        self.reproject_execution(problem);
        self.invalidate_detail();
        true
    }

    fn reproject_execution(&mut self, problem: usize) -> bool {
        let Some(update) = self
            .run_view
            .as_ref()
            .and_then(|view| view.task_update(&self.problems[problem].task_id))
        else {
            return false;
        };
        self.apply_execution_update(update)
    }

    pub(super) fn run_rejected(
        &mut self,
        target: &RunTarget,
        run_id: RunId,
        error: Option<String>,
    ) -> bool {
        if self.watch_generation_invalid {
            return false;
        }
        let Some(problem) = self.problem_for_run_target(target) else {
            return false;
        };
        let state = &mut self.problems[problem];
        let staged_execution = state
            .staged_execution
            .as_ref()
            .filter(|(staged, _)| *staged == run_id);
        let staged_input = state
            .user_inputs
            .ready_mut()
            .and_then(|ready| ready.staged_runs.remove(&run_id));
        let unstaged = staged_execution.is_none() && staged_input.is_none();
        let live = staged_execution.is_some_and(|(_, lifetime)| !lifetime.is_retired())
            || staged_input.is_some_and(|(_, lifetime)| !lifetime.is_retired());
        let mut changed = !unstaged;
        // A Workspace save can be rejected without a local request. Its diagnostic may
        // still be shown, provided nothing newer has been issued or projected here.
        if let Some(error) = error
            && (live && state.own_request_id == Some(run_id)
                || unstaged && state.own_request_id.is_none_or(|own| own < run_id))
            && state
                .latest_execution_id
                .is_none_or(|accepted| accepted < run_id)
            && state
                .run_rejection
                .as_ref()
                .is_none_or(|(rejected, _)| *rejected < run_id)
        {
            state.run_rejection = Some((run_id, error));
            changed = true;
        }
        if staged_execution.is_some() {
            state.staged_execution = None;
            self.reproject_execution(problem);
        }
        if changed {
            self.invalidate_detail();
        }
        changed
    }

    pub(super) fn workspace_watch_invalidated(&mut self) {
        self.watch_generation_invalid = true;
        self.run_view = None;
        self.pending_user_input_runs.clear();
        for index in 0..self.problems.len() {
            let problem = &mut self.problems[index];
            problem.staged_execution = None;
            problem.run_rejection = None;
            problem.execution.reset_source();
            problem.execution.stress = StressState::default();
            if let Some(ready) = problem.user_inputs.ready_mut() {
                ready.clear_runs();
            }
            self.finish_following_stress(index);
        }
        self.workspace_watch_warning = Some(
            "Workspace watch generation changed. Reopen the contest to display current results."
                .into(),
        );
        self.invalidate_detail();
    }

    pub(super) fn select_saved_source(
        &mut self,
        saved: super::SavedSource,
        destination: &Path,
    ) -> bool {
        if self.watch_generation_invalid {
            return false;
        }
        let Some(problem) = self.problem_for_run_target(&saved.target) else {
            return false;
        };
        // The receipt names the saved file. Display that file in this view's Contest
        // directory, and only as a source of the receipt's problem.
        if saved.name.index() != self.problems[problem].index
            || saved.path.file_name() != Some(OsStr::new(saved.name.file_name()))
        {
            return false;
        }
        let Some(source) = SourceState::new(destination.join(saved.name.file_name()), saved.name)
        else {
            return false;
        };
        let previous = self.displayed_detail_case();
        self.disarm_user_input_delete();
        let state = &mut self.problems[problem];
        let source_changed = state.source.as_ref() != Some(&source);
        let selection_changed =
            self.selected_problem != problem || state.detail_mode != DetailMode::Samples;
        state.set_detail_mode(DetailMode::Samples);
        if source_changed {
            let revision = state.user_input_start_gate.display_source(&source.name);
            state.run_rejection = None;
            if let Some(ready) = state.user_inputs.ready_mut() {
                ready.retain_runs(|run| {
                    run.snapshot.source_revision == revision
                        && run.source.as_ref() == Some(&source.name)
                });
            }
            state.source = Some(source);
            state.source_revision = revision;
            state.hide_results_of_other_sources();
        }
        self.selected_problem = problem;
        if selection_changed {
            self.case_selection = self.problems[problem].first_case_selection();
            self.reset_folds_if_displayed_case_changed(previous);
            self.reset_detail_scroll();
        }
        if selection_changed || source_changed {
            self.invalidate_detail();
        }
        selection_changed || source_changed
    }

    fn set_source(&mut self, problem: usize, source: SourceState, changed: bool) -> bool {
        // A source belongs to the problem whose label it carries.
        if self
            .problems
            .get(problem)
            .is_none_or(|state| state.index != source.name.index())
        {
            return false;
        }

        let preserve_editor = changed && self.user_input_editor_active();
        self.disarm_user_input_delete();
        let previous_detail_case = self.displayed_detail_case();
        let state = &mut self.problems[problem];
        let same_source = state.source.as_ref() == Some(&source);
        // Notifications invalidate results even if edits were coalesced by the watcher.
        // Merely opening the already-selected source does not constitute a source change.
        if changed || !same_source {
            state.source_revision = state.user_input_start_gate.select_source(&source.name);
            state.run_rejection = None;
            if let Some(ready) = state.user_inputs.ready_mut() {
                ready.clear_runs();
            }
        }
        state.source = Some(source);
        if !same_source {
            state.hide_results_of_other_sources();
        }
        if preserve_editor {
            // Continue tracking and testing saves without taking input focus from an editor,
            // even when the notification concerns a different problem.
            self.invalidate_detail();
            return true;
        }
        // Opening another file while a Stress attempt of a different source still runs keeps
        // the Stress view, so that the attempt (labeled with its own file) stays visible and
        // can be stopped. A save queues a sample run, which supersedes the attempt.
        let state = &mut self.problems[problem];
        // A save of the problem whose samples are shown leaves the case that is looked at.
        let keeps_case =
            changed && self.selected_problem == problem && state.detail_mode == DetailMode::Samples;
        let keeps_running_stress = !changed
            && matches!(
                state.stress.phase,
                StressPhase::Queued | StressPhase::Compiling | StressPhase::Running
            )
            && state.other_source(state.stress.source.as_ref()).is_some();
        if keeps_running_stress {
            state.set_detail_mode(DetailMode::Stress);
            state.followed_stress = state.stress.id;
        } else {
            state.set_detail_mode(DetailMode::Samples);
        }
        self.selected_problem = problem;
        if keeps_case {
            self.reconcile_case_selection(problem);
        } else {
            self.case_selection = self.problems[problem].first_case_selection();
        }
        self.reset_folds_if_displayed_case_changed(previous_detail_case);
        self.reset_detail_scroll();
        self.invalidate_detail();

        true
    }
    fn retire_other_stress_requests(&mut self, keep_problem: usize) {
        for index in 0..self.problems.len() {
            if index == keep_problem {
                continue;
            }

            let problem = &mut self.problems[index];
            if problem.stress.id.is_some()
                && matches!(
                    problem.stress.phase,
                    StressPhase::Queued | StressPhase::Compiling | StressPhase::Running
                )
            {
                problem.stress.id = None;
                problem.stress.phase = StressPhase::Cancelled;
                self.finish_following_stress(index);
            }
        }
    }

    /// A live view targets the accepted Stress, even when a provisional run covers its display.
    pub fn active_stress_identity(&self) -> Option<(usize, RunId)> {
        if let Some(view) = &self.run_view {
            let (task_id, run_id) = view.active_stress()?;
            let problem = self
                .problems
                .iter()
                .position(|state| state.task_id == *task_id)?;
            return Some((problem, run_id));
        }
        // Screens without a worker subscription use local execution state.
        let mut active = self
            .problems
            .iter()
            .enumerate()
            .filter_map(|(problem, state)| {
                matches!(
                    state.stress.phase,
                    StressPhase::Queued | StressPhase::Compiling | StressPhase::Running
                )
                .then_some((problem, state.stress.id))
            });
        let (problem, run_id) = active.next()?;
        if active.next().is_some() {
            return None;
        }
        run_id.map(|run_id| (problem, run_id))
    }

    pub fn cancel_stress(&mut self, problem: usize, run_id: RunId) -> bool {
        let affects_current_detail = self.selected_problem == problem
            && self
                .problems
                .get(problem)
                .is_some_and(|problem| problem.detail_mode == DetailMode::Stress);
        let Some(state) = self.problems.get_mut(problem) else {
            return false;
        };
        if state.stress.id != Some(run_id) || !state.execution.cancel_stress() {
            return false;
        }

        self.problems[problem].stress_setup = StressSetupState::None;
        self.finish_following_stress(problem);
        if affects_current_detail {
            self.invalidate_detail();
        }
        true
    }

    pub(super) fn stop_stress_sent(&mut self, problem: usize, run_id: RunId) -> bool {
        // The worker validates the target and publishes cancellation for tracked views.
        self.run_view.is_some() || self.cancel_stress(problem, run_id)
    }

    pub fn queue_run(&mut self, problem: usize) -> Option<RunRequest> {
        if self.watch_generation_invalid {
            return None;
        }
        self.disarm_user_input_delete();
        let source = self.problems.get(problem)?.source.as_ref()?.name.clone();
        if self.run_view.is_none() {
            self.retire_user_input_runs();
            self.retire_other_stress_requests(problem);
        }
        let debug = self.debug && source.language() == Language::Cpp;

        let request = self.run_generation.request(
            &self.problems[problem].task_id,
            source,
            debug,
            RunKind::Samples,
        );

        let previous_detail_case = self.displayed_detail_case();
        self.problems[problem].set_detail_mode(DetailMode::Samples);
        self.problems[problem].stage_execution(&request);
        self.problems[problem].execution.queue_samples(
            request.run_id,
            request.source.clone(),
            debug,
        );
        if self.selected_problem == problem {
            let displayed_case_changed = self.displayed_detail_case() != previous_detail_case;
            if displayed_case_changed || self.selected_user_input().is_none() {
                self.reset_detail_scroll();
                self.reset_folds_if_displayed_case_changed(previous_detail_case);
                if !displayed_case_changed {
                    self.reset_detail_folds();
                }
                self.invalidate_detail();
            }
        }

        Some(request)
    }

    pub fn queue_stress(&mut self, problem: usize, base_seed: u64) -> Option<RunRequest> {
        if self.watch_generation_invalid {
            return None;
        }
        self.disarm_user_input_delete();
        let source = self.problems.get(problem)?.source.as_ref()?.name.clone();
        if self.run_view.is_none() {
            self.retire_user_input_runs();
            self.retire_other_stress_requests(problem);
        }
        let debug = self.debug && source.language() == Language::Cpp;

        let request = self.run_generation.request(
            &self.problems[problem].task_id,
            source,
            debug,
            RunKind::Stress {
                base_seed,
                count: None,
            },
        );

        self.problems[problem].set_detail_mode(DetailMode::Stress);
        self.problems[problem].stage_execution(&request);
        self.problems[problem].execution.queue_stress(
            request.run_id,
            request.source.clone(),
            base_seed,
            None,
        );
        self.problems[problem].stress_setup = StressSetupState::None;
        self.reset_detail_scroll();
        if self.selected_problem == problem {
            self.reset_detail_folds();
            self.invalidate_detail();
        }

        Some(request)
    }

    pub(super) fn compile_diagnostics(
        &mut self,
        problem: usize,
        run_id: RunId,
        stderr: String,
    ) -> bool {
        self.apply_attempt_state(problem, run_id, |state| {
            state.compile_diagnostics(run_id, stderr)
        })
    }

    pub fn run_started(&mut self, problem: usize, run_id: RunId) -> bool {
        self.user_input_run_started(problem, run_id)
            || self.apply_attempt_state(problem, run_id, |state| state.started(run_id))
    }

    pub fn run_completed(&mut self, problem: usize, run_id: RunId) -> bool {
        self.apply_attempt_state(problem, run_id, |state| state.completed(run_id))
    }

    pub fn run_failed(&mut self, problem: usize, run_id: RunId, error: String) -> bool {
        self.user_input_run_failed(problem, run_id, &error)
            || self.apply_attempt_state(problem, run_id, |state| state.failed(run_id, error))
    }

    fn apply_attempt_state(
        &mut self,
        problem: usize,
        run_id: RunId,
        apply: impl FnOnce(&mut ExecutionState) -> bool,
    ) -> bool {
        let Some(state) = self.problems.get_mut(problem) else {
            return false;
        };
        let Some(mode) = state.execution.attempt_mode(run_id) else {
            return false;
        };
        if !apply(&mut state.execution) {
            return false;
        }
        state.hide_results_of_other_sources();
        if mode == DetailMode::Stress {
            state.stress_setup = StressSetupState::None;
            self.finish_following_stress(problem);
        }
        if self.displays_attempt_detail(problem, mode) {
            self.invalidate_detail();
        }
        true
    }

    pub fn run_requeued(&mut self, problem: usize, run_id: RunId) -> bool {
        let Some(state) = self.problems.get_mut(problem) else {
            return false;
        };
        if !state.execution.requeued(run_id) {
            return false;
        }
        if self.selected_problem == problem {
            self.reconcile_case_selection(problem);
        }
        if self.displays_attempt_detail(problem, DetailMode::Samples) {
            self.reset_detail_scroll();
            self.reset_detail_folds();
            self.invalidate_detail();
        }

        true
    }

    pub fn run_event(&mut self, problem: usize, run_id: RunId, event: TestEvent) -> bool {
        let affects_current_detail = match &event {
            TestEvent::TestCaseAccepted { number, .. }
            | TestEvent::TestCaseComparison { number, .. }
            | TestEvent::TestCaseWrongAnswer { number, .. }
            | TestEvent::TestCaseRuntimeError { number, .. }
            | TestEvent::TestCaseTimedOut { number, .. }
            | TestEvent::TestCaseStderr { number, .. } => {
                number.checked_sub(1) == self.selected_test_detail_for(problem)
            }
            _ => self.displays_attempt_detail(problem, DetailMode::Samples),
        };

        let layout_event = matches!(&event, TestEvent::TestCaseLayout { .. });
        let case_count_event = matches!(
            &event,
            TestEvent::TestRunStarted { .. } | TestEvent::NoSamples
        );
        let previous_detail_case = self.displayed_detail_case();
        let Some(state) = self.problems.get_mut(problem) else {
            return false;
        };
        if !state.execution.run_event(run_id, event) {
            return false;
        }
        state.hide_results_of_other_sources();
        if layout_event || case_count_event {
            if self.selected_problem == problem {
                self.reconcile_case_selection(problem);
            }
            if affects_current_detail
                || (case_count_event && self.displayed_detail_case() != previous_detail_case)
            {
                self.reset_detail_scroll();
                self.reset_folds_if_displayed_case_changed(previous_detail_case);
            }
        }
        if affects_current_detail
            || (!layout_event && self.displayed_detail_case() != previous_detail_case)
        {
            self.invalidate_detail();
        }
        true
    }

    pub fn stress_event(&mut self, problem: usize, run_id: RunId, event: StressEvent) -> bool {
        if !matches!(&event, StressEvent::Failed { .. }) {
            return self
                .apply_attempt_state(problem, run_id, |state| state.stress_event(run_id, event));
        }
        let previous_detail_case = self.displayed_detail_case();
        let affects_current_detail = self.selected_problem == problem
            && self.problems.get(problem).is_some_and(|state| {
                state.detail_mode == DetailMode::Stress
                    || (state.detail_mode == DetailMode::Samples
                        && state.saved_stress_case.is_some()
                        && self.selected_test_case() == Some(state.sample_cases))
            });

        let Some(state) = self.problems.get_mut(problem) else {
            return false;
        };
        if !state.execution.stress_event(run_id, event) {
            return false;
        }
        state.hide_results_of_other_sources();
        state.stress_setup = StressSetupState::None;
        self.finish_following_stress(problem);
        if self.selected_problem == problem {
            self.reconcile_case_selection(problem);
        }
        let displayed_case_changed = self.displayed_detail_case() != previous_detail_case;
        if affects_current_detail || displayed_case_changed {
            self.reset_detail_folds();
            if displayed_case_changed {
                self.reset_detail_scroll();
            }
            self.invalidate_detail();
        }

        true
    }

    pub fn problems(&self) -> &[ProblemState] {
        &self.problems
    }

    pub fn selected_case_state(&self) -> Option<&CaseState> {
        self.current_problem()?
            .run
            .cases
            .get(self.selected_test_case()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Problem;
    use crate::tui::detail::DetailDocument;

    fn contest(problem_count: usize) -> Contest {
        Contest {
            contest_id: "abc123".to_string(),
            problems: (0..problem_count)
                .map(|index| Problem {
                    index: char::from(b'A' + index as u8).to_string(),
                    title: format!("Problem {index}"),
                    task_id: format!("abc123_{index}"),
                    url: format!("https://example.invalid/{index}"),
                    sample_count: 0,
                })
                .collect(),
        }
    }

    fn assert_selection_invariant(app: &WatchApp) {
        if app.problems.is_empty() {
            assert_eq!(app.selected_problem, 0);
            assert_eq!(app.case_selection, None);
            return;
        }

        assert!(app.selected_problem < app.problems.len());
        let problem = app.current_problem().unwrap();
        match app.case_selection {
            Some(selection) => assert!(problem.contains_case_selection(selection)),
            None => assert!(problem.first_case_selection().is_none()),
        }
    }

    fn queued_cpp_app(total_cases: usize) -> (WatchApp, RunId) {
        let mut app = WatchApp::new(&contest(1), vec![total_cases]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));
        let request = app.queue_run(0).unwrap();
        (app, request.run_id)
    }

    #[test]
    fn rebuilt_watch_model_keeps_scope_ids_and_task_source_revision_monotonic() {
        let contest = contest(1);
        let scope = RunGeneration::new(&contest.contest_id);
        let model = || {
            WatchApp::new_with_run_generation(
                &contest,
                scope.clone(),
                vec![0],
                vec![None],
                vec![loaded_user_inputs(&[(1, "stdin")])],
            )
            .unwrap()
        };
        let source = PathBuf::from("A.py");
        let mut first = model();
        assert!(first.source_changed(0, source.clone(), Language::Python));
        let old_run = first.queue_run(0).unwrap();
        let old_revision = first.problems[0].source_revision;
        let old_gate = first.problems[0].user_input_start_gate.clone();

        let mut rebuilt = model();
        assert!(rebuilt.source_changed(0, source.clone(), Language::Python));
        let new_run = rebuilt.queue_run(0).unwrap();
        assert_eq!(new_run.target, old_run.target);
        assert_eq!(new_run.run_id, old_run.run_id + 1);
        assert!(rebuilt.problems[0].source_revision > old_revision);
        assert!(!old_gate.is_retired(old_revision));
        assert!(
            rebuilt
                .source_removed(
                    0,
                    &source,
                    &crate::source_name::SourceName::primary_fixture("A", Language::Python),
                )
                .is_some_and(|removal| removal.retired_before.is_some())
        );
        assert!(old_gate.is_retired(old_revision));
    }

    fn detail_text(app: &WatchApp) -> String {
        DetailDocument::from_app(app)
            .segments()
            .map(|segment| segment.text())
            .collect()
    }

    fn assert_all_folds_expanded(app: &WatchApp) {
        for kind in [
            DetailSectionKind::Input,
            DetailSectionKind::Expected,
            DetailSectionKind::Actual,
            DetailSectionKind::Stderr,
        ] {
            assert!(!app.detail_fold_state().is_collapsed(kind), "{kind:?}");
        }
    }

    fn loaded_user_inputs(inputs: &[(u64, &str)]) -> UserInputState {
        UserInputState::loaded(
            inputs
                .iter()
                .map(|(id, content)| PersistedUserInputState {
                    id: *id,
                    content: (*content).to_string(),
                })
                .collect(),
        )
    }

    fn assert_case_selection(app: &WatchApp, expected: Option<CaseSelection>) {
        assert_eq!(app.case_selection(), expected);
        assert_selection_invariant(app);
    }

    #[test]
    fn user_input_draft_is_one_unsaved_empty_edit_and_cancel_discards_it() {
        let mut state = UserInputReadyState::new(vec![PersistedUserInputState {
            id: 1,
            content: "persisted\n".to_string(),
        }]);

        state.begin_draft().unwrap();

        let edit = state.edit().unwrap();
        assert_eq!(edit.target(), UserInputEditTarget::Draft);
        assert_eq!(edit.buffer(), "");
        assert_eq!(state.edit_is_dirty(), Some(true));
        assert_eq!(
            state.begin_draft(),
            Err(UserInputEditStartError::AlreadyEditing)
        );
        assert_eq!(state.persisted()[0].content, "persisted\n");

        assert!(state.cancel_edit());
        assert!(state.edit().is_none());
        assert_eq!(state.edit_is_dirty(), None);
        assert!(!state.cancel_edit());
    }

    #[test]
    fn persisted_user_input_edit_is_exact_derived_and_cancel_preserves_content() {
        let original = "alpha\r\n\r\nomega\r\n";
        let mut state = UserInputReadyState::new(vec![PersistedUserInputState {
            id: 3,
            content: original.to_string(),
        }]);

        state.begin_persisted_edit(3).unwrap();
        assert_eq!(
            state.edit().unwrap().target(),
            UserInputEditTarget::Persisted(3)
        );
        assert_eq!(state.edit().unwrap().buffer(), original);
        assert_eq!(state.edit_is_dirty(), Some(false));

        state
            .edit_mut()
            .unwrap()
            .replace_buffer("alpha\r\n\r\nomega\n".to_string());
        assert_eq!(state.edit_is_dirty(), Some(true));

        state
            .edit_mut()
            .unwrap()
            .replace_buffer(original.to_string());
        assert_eq!(state.edit_is_dirty(), Some(false));

        assert!(state.cancel_edit());
        assert_eq!(state.persisted()[0].content, original);
    }

    #[test]
    fn editor_insert_delete_and_horizontal_movement_are_utf8_safe() {
        let mut state = UserInputReadyState::default();
        state.begin_draft().unwrap();
        let edit = state.edit_mut().unwrap();

        assert!(edit.insert("a界🙂"));
        assert_eq!(edit.buffer(), "a界🙂");
        assert_eq!(edit.cursor(), "a界🙂".len());
        assert!(edit.move_left());
        assert_eq!(edit.cursor(), "a界".len());
        assert!(edit.backspace());
        assert_eq!(edit.buffer(), "a🙂");
        assert_eq!(edit.cursor(), 1);
        assert!(edit.delete());
        assert_eq!(edit.buffer(), "a");
        assert_eq!(edit.cursor(), 1);
        assert!(edit.move_left());
        assert_eq!(edit.cursor(), 0);
        assert!(edit.move_right());
        assert_eq!(edit.cursor(), 1);
        assert!(edit.buffer().is_char_boundary(edit.cursor()));
    }

    #[test]
    fn editor_horizontal_movement_never_enters_a_crlf_pair() {
        let mut state = UserInputReadyState::default();
        state.begin_draft().unwrap();
        let edit = state.edit_mut().unwrap();
        assert!(edit.insert("a\r\nb\r\n"));

        for expected in [4, 3, 1, 0] {
            assert!(edit.move_left());
            assert_eq!(edit.cursor(), expected);
            assert!(edit.buffer().is_char_boundary(edit.cursor()));
            assert!(!matches!(
                edit.buffer().as_bytes().get(edit.cursor()),
                Some(b'\n')
            ));
        }
        assert!(!edit.move_left());

        for expected in [1, 3, 4, 6] {
            assert!(edit.move_right());
            assert_eq!(edit.cursor(), expected);
            assert!(edit.buffer().is_char_boundary(edit.cursor()));
            assert!(!matches!(
                edit.buffer().as_bytes().get(edit.cursor()),
                Some(b'\n')
            ));
        }
        assert!(!edit.move_right());
        assert_eq!(edit.buffer(), "a\r\nb\r\n");

        edit.replace_buffer("界\r\n🙂\r\n".to_string());
        assert!(edit.move_left());
        assert_eq!(edit.cursor(), "界\r\n🙂".len());
        assert!(edit.buffer().is_char_boundary(edit.cursor()));
        assert!(edit.move_left());
        assert_eq!(edit.cursor(), "界\r\n".len());
        assert!(edit.move_left());
        assert_eq!(edit.cursor(), "界".len());
        assert!(edit.buffer().is_char_boundary(edit.cursor()));
        assert!(edit.move_right());
        assert_eq!(edit.cursor(), "界\r\n".len());
        assert!(edit.buffer().is_char_boundary(edit.cursor()));
    }

    #[test]
    fn editor_backspace_and_delete_remove_crlf_as_one_logical_newline() {
        let mut edit = UserInputEditState {
            target: UserInputEditTarget::Draft,
            buffer: "a\r\nb\r\n".to_string(),
            cursor: "a\r\n".len(),
            preferred_column: None,
            save_error: None,
            installed_draft_id: None,
        };
        assert!(edit.backspace());
        assert_eq!(edit.buffer(), "ab\r\n");
        assert_eq!(edit.cursor(), 1);
        assert!(edit.buffer().is_char_boundary(edit.cursor()));

        edit.replace_buffer("a\r\nb\r\n".to_string());
        edit.cursor = 1;
        assert!(edit.delete());
        assert_eq!(edit.buffer(), "ab\r\n");
        assert_eq!(edit.cursor(), 1);
        assert!(edit.buffer().is_char_boundary(edit.cursor()));

        edit.replace_buffer("界\r\n🙂".to_string());
        edit.cursor = "界\r\n".len();
        assert!(edit.backspace());
        assert_eq!(edit.buffer(), "界🙂");
        assert_eq!(edit.cursor(), "界".len());
        assert!(edit.buffer().is_char_boundary(edit.cursor()));

        edit.replace_buffer("界\r\n🙂".to_string());
        edit.cursor = "界".len();
        assert!(edit.delete());
        assert_eq!(edit.buffer(), "界🙂");
        assert_eq!(edit.cursor(), "界".len());
        assert!(edit.buffer().is_char_boundary(edit.cursor()));
    }

    #[test]
    fn editor_leaves_lone_carriage_return_and_line_feed_independent() {
        for newline in ['\r', '\n'] {
            let mut edit = UserInputEditState {
                target: UserInputEditTarget::Draft,
                buffer: format!("a{newline}b"),
                cursor: 1,
                preferred_column: None,
                save_error: None,
                installed_draft_id: None,
            };
            assert!(edit.move_right());
            assert_eq!(edit.cursor(), 2);
            assert!(edit.buffer().is_char_boundary(edit.cursor()));
            assert!(edit.move_left());
            assert_eq!(edit.cursor(), 1);
            assert!(edit.delete());
            assert_eq!(edit.buffer(), "ab");
            assert_eq!(edit.cursor(), 1);
            assert!(edit.buffer().is_char_boundary(edit.cursor()));

            edit.replace_buffer(format!("a{newline}b"));
            edit.cursor = 2;
            assert!(edit.backspace());
            assert_eq!(edit.buffer(), "ab");
            assert_eq!(edit.cursor(), 1);
            assert!(edit.buffer().is_char_boundary(edit.cursor()));
        }
    }

    #[test]
    fn editor_mutations_that_form_crlf_do_not_leave_the_cursor_between_the_pair() {
        let mut edit = UserInputEditState {
            target: UserInputEditTarget::Draft,
            buffer: "\n".to_string(),
            cursor: 0,
            preferred_column: None,
            save_error: None,
            installed_draft_id: None,
        };
        assert!(edit.insert("\r"));
        assert_eq!(edit.buffer(), "\r\n");
        assert_eq!(edit.cursor(), 2);
        assert!(edit.buffer().is_char_boundary(edit.cursor()));

        edit.replace_buffer("\rX\n".to_string());
        edit.cursor = 2;
        assert!(edit.backspace());
        assert_eq!(edit.buffer(), "\r\n");
        assert_eq!(edit.cursor(), 0);
        assert!(edit.buffer().is_char_boundary(edit.cursor()));

        edit.replace_buffer("\rX\n".to_string());
        edit.cursor = 1;
        assert!(edit.delete());
        assert_eq!(edit.buffer(), "\r\n");
        assert_eq!(edit.cursor(), 0);
        assert!(edit.buffer().is_char_boundary(edit.cursor()));
    }

    #[test]
    fn editor_enter_home_end_and_vertical_movement_preserve_blank_and_trailing_lines() {
        let mut state = UserInputReadyState::default();
        state.begin_draft().unwrap();
        let edit = state.edit_mut().unwrap();
        assert!(edit.insert("abc\n界\n\nxyz\n"));
        assert_eq!(edit.cursor(), edit.buffer().len());

        assert!(edit.move_left());
        assert_eq!(edit.cursor(), "abc\n界\n\nxyz".len());
        assert!(edit.move_up());
        assert_eq!(edit.cursor(), "abc\n界\n".len());
        assert!(edit.move_up());
        assert_eq!(edit.cursor(), "abc\n界".len());
        assert!(edit.move_home());
        assert_eq!(edit.cursor(), "abc\n".len());
        assert!(edit.move_end());
        assert_eq!(edit.cursor(), "abc\n界".len());
        assert!(edit.move_down());
        assert_eq!(edit.cursor(), "abc\n界\n".len());
        assert_eq!(edit.buffer(), "abc\n界\n\nxyz\n");
    }

    #[test]
    fn editor_exact_insert_never_normalizes_existing_or_pasted_crlf() {
        let original = "a\r\nb\r\n";
        let mut state = UserInputReadyState::new(vec![PersistedUserInputState {
            id: 7,
            content: original.to_string(),
        }]);
        state.begin_persisted_edit(7).unwrap();
        let edit = state.edit_mut().unwrap();
        assert!(edit.insert(" \r\n\n  tail\r\n"));
        assert_eq!(edit.buffer(), "a\r\nb\r\n \r\n\n  tail\r\n");
        assert_eq!(state.persisted()[0].content, original);
    }

    #[test]
    fn editor_line_movement_treats_crlf_as_one_logical_line_break() {
        let mut state = UserInputReadyState::default();
        state.begin_draft().unwrap();
        let edit = state.edit_mut().unwrap();
        assert!(edit.insert("ab\r\n界x\r\n"));

        assert!(edit.move_up());
        assert_eq!(edit.cursor(), "ab\r\n".len());
        assert!(edit.move_end());
        assert_eq!(edit.cursor(), "ab\r\n界x".len());
        assert!(edit.move_up());
        assert_eq!(edit.cursor(), "ab".len());
        assert!(edit.move_down());
        assert_eq!(edit.cursor(), "ab\r\n界x".len());
        assert_eq!(edit.buffer(), "ab\r\n界x\r\n");
    }

    #[test]
    fn new_user_input_creates_selects_and_edits_one_memory_only_draft() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![2],
            vec![None],
            vec![loaded_user_inputs(&[(3, "persisted\n")])],
        )
        .unwrap();
        let total_cases = app.current_problem().unwrap().total_cases;
        let run_cases = app.current_problem().unwrap().run.cases.len();

        assert!(app.begin_new_user_input().unwrap());
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Draft))
        );
        assert!(app.user_input_editor_active());
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), "");
        assert_eq!(app.selected_user_input_edit().unwrap().cursor(), 0);
        assert_eq!(app.current_problem().unwrap().total_cases, total_cases);
        assert_eq!(app.current_problem().unwrap().run.cases.len(), run_cases);
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_input_selections()
                .filter(|selection| {
                    *selection == CaseSelection::UserInput(UserInputSelection::Draft)
                })
                .count(),
            1
        );
    }

    #[test]
    fn reopening_an_existing_draft_preserves_buffer_cursor_and_single_edit_invariant() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![1],
            vec![None],
            vec![loaded_user_inputs(&[])],
        )
        .unwrap();
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert("123\n456"));
        assert!(app.edit_user_input_left());
        let cursor = app.selected_user_input_edit().unwrap().cursor();
        assert!(
            app.next_case(),
            "navigation may leave an active edit selected elsewhere"
        );
        assert!(!app.user_input_editor_active());

        assert!(app.begin_new_user_input().unwrap());
        let edit = app.selected_user_input_edit().unwrap();
        assert_eq!(edit.buffer(), "123\n456");
        assert_eq!(edit.cursor(), cursor);
        assert_eq!(edit.target(), UserInputEditTarget::Draft);
    }

    #[test]
    fn new_user_input_never_silently_discards_a_persisted_edit() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "original\r\n")])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        assert!(app.edit_user_input_insert("edited"));
        let buffer = app.selected_user_input_edit().unwrap().buffer().to_string();

        assert_eq!(
            app.begin_new_user_input(),
            Err(UserInputEditStartError::AlreadyEditing)
        );
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), buffer);
        assert_eq!(
            app.selected_user_input_edit().unwrap().target(),
            UserInputEditTarget::Persisted(3)
        );
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "original\r\n"
        );
    }

    #[test]
    fn draft_cancel_restores_valid_selection_and_reconciles_a_removed_target() {
        let mut app = WatchApp::new(&contest(1), vec![2]).unwrap();
        assert!(app.next_case());
        assert_eq!(app.case_selection(), Some(CaseSelection::Test(1)));
        app.begin_new_user_input().unwrap();
        assert!(app.edit_user_input_insert("discard me"));
        assert!(app.cancel_user_input_edit());
        assert_eq!(app.case_selection(), Some(CaseSelection::Test(1)));
        assert!(app.active_user_input_edit().is_none());

        app.begin_new_user_input().unwrap();
        app.problems[0].sample_cases = 1;
        app.problems[0].total_cases = 1;
        assert!(app.cancel_user_input_edit());
        assert_eq!(app.case_selection(), Some(CaseSelection::Test(0)));
        assert_selection_invariant(&app);
    }

    #[test]
    fn draft_cancel_restores_sample_saved_stress_persisted_and_none_semantically() {
        let stress = || Sample {
            input: "stress input\n".to_string(),
            output: "stress output\n".to_string(),
        };

        let mut sample = WatchApp::new(&contest(1), vec![2]).unwrap();
        assert!(sample.next_case());
        sample.begin_new_user_input().unwrap();
        assert!(sample.cancel_user_input_edit());
        assert_case_selection(&sample, Some(CaseSelection::Test(1)));

        let mut saved = WatchApp::new_with_session_data(
            &contest(1),
            vec![2],
            vec![Some(stress())],
            vec![loaded_user_inputs(&[])],
        )
        .unwrap();
        assert!(saved.next_case());
        assert!(saved.next_case());
        saved.begin_new_user_input().unwrap();
        assert!(saved.cancel_user_input_edit());
        assert_case_selection(&saved, Some(CaseSelection::Test(2)));

        let mut persisted = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(41, "input\n")])],
        )
        .unwrap();
        persisted.begin_new_user_input().unwrap();
        assert!(persisted.cancel_user_input_edit());
        assert_case_selection(
            &persisted,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(41))),
        );

        let mut none = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[])],
        )
        .unwrap();
        assert_case_selection(&none, None);
        none.begin_new_user_input().unwrap();
        assert!(none.cancel_user_input_edit());
        assert_case_selection(&none, None);
    }

    #[test]
    fn draft_cancel_re_resolves_saved_stress_after_sample_count_changes() {
        let stress = || SavedStressCaseState {
            input: Arc::new("stress input\n".to_string()),
            expected: Arc::new("stress output\n".to_string()),
        };

        for (initial_samples, changed_samples) in [(2, 3), (3, 1)] {
            let mut app = WatchApp::new_with_session_data(
                &contest(1),
                vec![initial_samples],
                vec![Some(Sample {
                    input: "stress input\n".to_string(),
                    output: "stress output\n".to_string(),
                })],
                vec![loaded_user_inputs(&[])],
            )
            .unwrap();
            app.case_selection = Some(CaseSelection::Test(initial_samples));
            app.begin_new_user_input().unwrap();

            app.problems[0].sample_cases = changed_samples;
            app.problems[0].total_cases = changed_samples + 1;
            app.problems[0].saved_stress_case = Some(stress());

            assert!(app.cancel_user_input_edit());
            assert_case_selection(&app, Some(CaseSelection::Test(changed_samples)));
        }
    }

    #[test]
    fn draft_cancel_falls_back_instead_of_aliasing_a_disappeared_semantic_target() {
        let mut sample = WatchApp::new(&contest(1), vec![2]).unwrap();
        sample.case_selection = Some(CaseSelection::Test(1));
        sample.begin_new_user_input().unwrap();
        sample.problems[0].sample_cases = 1;
        sample.problems[0].total_cases = 1;
        assert!(sample.cancel_user_input_edit());
        assert_case_selection(&sample, Some(CaseSelection::Test(0)));

        let mut saved = WatchApp::new_with_session_data(
            &contest(1),
            vec![1],
            vec![Some(Sample {
                input: "stress input\n".to_string(),
                output: "stress output\n".to_string(),
            })],
            vec![loaded_user_inputs(&[])],
        )
        .unwrap();
        saved.case_selection = Some(CaseSelection::Test(1));
        saved.begin_new_user_input().unwrap();
        saved.problems[0].saved_stress_case = None;
        saved.problems[0].total_cases = 1;
        assert!(saved.cancel_user_input_edit());
        assert_case_selection(&saved, Some(CaseSelection::Test(0)));

        let mut persisted = WatchApp::new_with_session_data(
            &contest(1),
            vec![1],
            vec![None],
            vec![loaded_user_inputs(&[(73, "input\n")])],
        )
        .unwrap();
        persisted.case_selection =
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(73)));
        persisted.begin_new_user_input().unwrap();
        persisted.problems[0]
            .user_inputs
            .ready_mut()
            .unwrap()
            .persisted
            .clear();
        assert!(persisted.cancel_user_input_edit());
        assert_case_selection(&persisted, Some(CaseSelection::Test(0)));
    }

    #[test]
    fn persisted_cancel_keeps_selection_and_exact_backend_loaded_content() {
        let original = "4\r\n1 2 3 4\r\n";
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(9, original)])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), original);
        assert!(app.edit_user_input_insert("x"));
        assert!(app.cancel_user_input_edit());
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(9)))
        );
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            original
        );
    }

    #[test]
    fn edit_state_is_problem_local_and_survives_navigation_and_run_events() {
        let mut app = WatchApp::new_with_session_data(
            &contest(2),
            vec![1, 0],
            vec![None, None],
            vec![
                loaded_user_inputs(&[(3, "A original\n")]),
                loaded_user_inputs(&[(8, "B original\n")]),
            ],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let request = app.queue_run(0).unwrap();
        assert!(app.next_case());
        app.begin_selected_user_input_edit().unwrap();
        assert!(app.edit_user_input_insert("A edit\n"));
        assert!(app.edit_user_input_left());
        let selection = app.case_selection();
        let buffer = app.selected_user_input_edit().unwrap().buffer().to_string();
        let cursor = app.selected_user_input_edit().unwrap().cursor();

        assert!(app.run_started(0, request.run_id));
        assert!(app.run_requeued(0, request.run_id));
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_completed(0, request.run_id));
        assert_eq!(app.case_selection(), selection);
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), buffer);
        assert_eq!(app.selected_user_input_edit().unwrap().cursor(), cursor);

        let failed_request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, failed_request.run_id));
        assert!(app.run_failed(0, failed_request.run_id, "runner failed".to_string()));
        assert_eq!(app.case_selection(), selection);
        assert_eq!(app.selected_user_input_edit().unwrap().buffer(), buffer);
        assert_eq!(app.selected_user_input_edit().unwrap().cursor(), cursor);

        assert!(app.next_problem());
        app.begin_selected_user_input_edit().unwrap();
        assert!(app.edit_user_input_insert("B edit"));
        assert!(app.previous_problem());
        assert_eq!(app.active_user_input_edit().unwrap().buffer(), buffer);
        assert_eq!(app.active_user_input_edit().unwrap().cursor(), cursor);
        assert_eq!(
            app.problems[1]
                .user_inputs
                .ready()
                .unwrap()
                .edit()
                .unwrap()
                .buffer(),
            "B original\nB edit"
        );
    }

    #[test]
    fn edit_content_mutation_keeps_detail_identity_scroll_and_non_input_folds() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "original")])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        app.detail_folds.expected_collapsed = true;
        assert!(app.scroll_detail_down(17));
        let identity = app.displayed_detail_case();
        let revision = app.detail_revision();

        assert!(app.edit_user_input_insert(" changed"));
        assert_eq!(app.displayed_detail_case(), identity);
        assert_eq!(app.detail_scroll(), 17);
        assert!(app.detail_folds.expected_collapsed);
        assert!(!app.detail_folds.input_collapsed);
        assert_ne!(app.detail_revision(), revision);
        app.toggle_detail_section(DetailSectionKind::Input);
        assert!(
            !app.detail_folds.input_collapsed,
            "editing Input stays expanded"
        );
    }

    #[test]
    fn draft_save_transition_persists_exact_content_without_changing_test_cases_or_scroll() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![2],
            vec![None],
            vec![loaded_user_inputs(&[(1, "one"), (3, "three")])],
        )
        .unwrap();
        assert!(app.next_case());
        assert!(app.begin_new_user_input().unwrap());
        assert!(app.edit_user_input_insert("alpha\r\n\r\nomega\n"));
        assert!(app.edit_user_input_left());
        assert!(app.scroll_detail_down(19));
        let total_cases = app.current_problem().unwrap().total_cases;
        let run_cases = app.current_problem().unwrap().run.cases.len();
        let snapshot = app.user_input_save_snapshot().unwrap();

        assert!(snapshot.dirty);
        assert_eq!(snapshot.target, UserInputEditTarget::Draft);
        assert_eq!(snapshot.content, "alpha\r\n\r\nomega\n");
        assert!(
            app.complete_draft_user_input_save(&snapshot, 8, None)
                .unwrap()
        );

        let problem = app.current_problem().unwrap();
        let ready = problem.user_inputs.ready().unwrap();
        assert_eq!(
            ready
                .persisted()
                .iter()
                .map(|input| (input.id, input.content.as_str()))
                .collect::<Vec<_>>(),
            [(1, "one"), (3, "three"), (8, "alpha\r\n\r\nomega\n")]
        );
        assert!(ready.edit().is_none());
        assert_eq!(problem.selection_before_draft, DraftReturnSelection::None);
        assert_eq!(problem.total_cases, total_cases);
        assert_eq!(problem.run.cases.len(), run_cases);
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8)))
        );
        assert_eq!(app.detail_scroll(), 19);
        assert!(!app.detail_folds.input_collapsed);
    }

    #[test]
    fn empty_draft_and_persisted_save_transitions_end_editing_with_stable_ids() {
        let mut draft = WatchApp::new(&contest(1), vec![0]).unwrap();
        draft.begin_new_user_input().unwrap();
        let snapshot = draft.user_input_save_snapshot().unwrap();
        assert!(snapshot.dirty);
        assert!(snapshot.content.is_empty());
        draft
            .complete_draft_user_input_save(&snapshot, 41, None)
            .unwrap();
        assert_eq!(
            draft
                .current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted(),
            &[PersistedUserInputState {
                id: 41,
                content: String::new(),
            }]
        );

        let mut persisted = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(8, "original\r\n")])],
        )
        .unwrap();
        persisted.begin_selected_user_input_edit().unwrap();
        let unchanged = persisted.user_input_save_snapshot().unwrap();
        assert!(!unchanged.dirty);
        persisted
            .complete_persisted_user_input_save(&unchanged, None)
            .unwrap();
        assert!(!persisted.user_input_editor_active());
        assert_eq!(
            persisted.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8)))
        );

        persisted.begin_selected_user_input_edit().unwrap();
        assert!(persisted.edit_user_input_insert("changed\n"));
        let changed = persisted.user_input_save_snapshot().unwrap();
        assert!(changed.dirty);
        persisted
            .complete_persisted_user_input_save(&changed, None)
            .unwrap();
        let ready = persisted
            .current_problem()
            .unwrap()
            .user_inputs
            .ready()
            .unwrap();
        assert_eq!(ready.persisted()[0].id, 8);
        assert_eq!(ready.persisted()[0].content, "original\r\nchanged\n");
        assert!(ready.edit().is_none());
    }

    #[test]
    fn dirty_state_is_exact_and_save_error_lifecycle_distinguishes_content_from_cursor() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "same\r\n")])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .edit_is_dirty(),
            Some(false)
        );
        assert!(app.edit_user_input_insert("x"));
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .edit_is_dirty(),
            Some(true)
        );
        assert!(app.edit_user_input_backspace());
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .edit_is_dirty(),
            Some(false)
        );

        let snapshot = app.user_input_save_snapshot().unwrap();
        app.fail_user_input_save(&snapshot, "permission denied".to_string(), None)
            .unwrap();
        assert_eq!(
            app.selected_user_input_edit().unwrap().save_error(),
            Some("permission denied")
        );
        assert!(app.edit_user_input_left());
        assert_eq!(
            app.selected_user_input_edit().unwrap().save_error(),
            Some("permission denied")
        );
        assert!(app.edit_user_input_insert("!"));
        assert_eq!(app.selected_user_input_edit().unwrap().save_error(), None);
        let snapshot = app.user_input_save_snapshot().unwrap();
        app.fail_user_input_save(&snapshot, "again".to_string(), None)
            .unwrap();
        assert!(app.cancel_user_input_edit());
        assert!(app.active_user_input_edit().is_none());
    }

    #[test]
    fn reconcile_transitions_preserve_edit_buffer_cursor_and_prevent_draft_recreate() {
        let mut draft = WatchApp::new(&contest(1), vec![0]).unwrap();
        draft.begin_new_user_input().unwrap();
        assert!(draft.edit_user_input_insert("snapshot\r\n"));
        assert!(draft.edit_user_input_left());
        let snapshot = draft.user_input_save_snapshot().unwrap();
        let cursor = draft.selected_user_input_edit().unwrap().cursor();
        draft
            .reconcile_draft_user_input_install_conflict(
                &snapshot,
                8,
                vec![PersistedUserInputState {
                    id: 8,
                    content: "different".to_string(),
                }],
                "installed content differs".to_string(),
            )
            .unwrap();
        let edit = draft.selected_user_input_edit().unwrap();
        assert_eq!(edit.target(), UserInputEditTarget::Persisted(8));
        assert_eq!(edit.buffer(), "snapshot\r\n");
        assert_eq!(edit.cursor(), cursor);
        assert_eq!(edit.save_error(), Some("installed content differs"));
        assert_eq!(
            draft.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8)))
        );

        let mut persisted = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "original")])],
        )
        .unwrap();
        persisted.begin_selected_user_input_edit().unwrap();
        persisted.edit_user_input_insert(" buffer\r\nsecond");
        assert!(persisted.edit_user_input_up());
        let snapshot = persisted.user_input_save_snapshot().unwrap();
        let cursor = persisted.selected_user_input_edit().unwrap().cursor();
        let preferred_column = persisted
            .selected_user_input_edit()
            .unwrap()
            .preferred_column;
        assert!(preferred_column.is_some());
        persisted
            .reconcile_persisted_user_input_save_failure(
                &snapshot,
                vec![PersistedUserInputState {
                    id: 3,
                    content: "disk changed".to_string(),
                }],
                "save failed".to_string(),
            )
            .unwrap();
        let ready = persisted
            .current_problem()
            .unwrap()
            .user_inputs
            .ready()
            .unwrap();
        assert_eq!(ready.persisted()[0].content, "disk changed");
        assert_eq!(ready.edit().unwrap().buffer(), "original buffer\r\nsecond");
        assert_eq!(ready.edit().unwrap().cursor(), cursor);
        assert_eq!(ready.edit().unwrap().preferred_column, preferred_column);
        assert_eq!(ready.edit().unwrap().save_error(), Some("save failed"));
    }

    #[test]
    fn missing_persisted_save_transition_reloads_disk_truth_and_recovers_as_draft() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(1, "runtime one"), (8, "target")])],
        )
        .unwrap();
        assert!(app.next_case());
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert(" first\r\nsecond");
        assert!(app.edit_user_input_up());
        let snapshot = app.user_input_save_snapshot().unwrap();
        let edit = app.selected_user_input_edit().unwrap();
        let buffer = edit.buffer().to_string();
        let cursor = edit.cursor();
        let preferred_column = edit.preferred_column;
        let reloaded = vec![
            PersistedUserInputState {
                id: 1,
                content: "disk one".to_string(),
            },
            PersistedUserInputState {
                id: 12,
                content: "disk twelve".to_string(),
            },
        ];

        let mut stale = snapshot.clone();
        stale.content.push('!');
        assert_eq!(
            app.reconcile_missing_persisted_user_input_save_failure(
                &stale,
                reloaded.clone(),
                "must not apply".to_string(),
            ),
            Err(UserInputSaveTransitionError::StaleSnapshot)
        );

        assert_eq!(
            app.reconcile_persisted_user_input_save_failure(
                &snapshot,
                reloaded.clone(),
                "save failed".to_string(),
            ),
            Err(UserInputSaveTransitionError::InvalidPersistedSnapshot)
        );
        assert_eq!(
            app.reconcile_missing_persisted_user_input_save_failure(
                &snapshot,
                reloaded,
                "recovered as a draft".to_string(),
            ),
            Ok(true)
        );

        let problem = app.current_problem().unwrap();
        let ready = problem.user_inputs.ready().unwrap();
        assert_eq!(
            ready
                .persisted()
                .iter()
                .map(|input| (input.id, input.content.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "disk one"), (12, "disk twelve")]
        );
        let edit = ready.edit().unwrap();
        assert_eq!(edit.target(), UserInputEditTarget::Draft);
        assert_eq!(edit.buffer(), buffer);
        assert_eq!(edit.cursor(), cursor);
        assert_eq!(edit.preferred_column, preferred_column);
        assert_eq!(edit.installed_draft_id, None);
        assert_eq!(edit.save_error(), Some("recovered as a draft"));
        assert_eq!(problem.selection_before_draft, DraftReturnSelection::None);
        assert_eq!(
            app.case_selection(),
            Some(CaseSelection::UserInput(UserInputSelection::Draft))
        );
        assert_eq!(ready.edit_is_dirty(), Some(true));
    }

    #[test]
    fn save_completion_rejects_a_snapshot_after_the_edit_buffer_changes() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "original")])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        let stale = app.user_input_save_snapshot().unwrap();
        assert!(app.edit_user_input_insert(" changed"));
        assert_eq!(
            app.complete_persisted_user_input_save(&stale, None),
            Err(UserInputSaveTransitionError::StaleSnapshot)
        );
        assert_eq!(
            app.selected_user_input_edit().unwrap().buffer(),
            "original changed"
        );
        assert_eq!(
            app.current_problem()
                .unwrap()
                .user_inputs
                .ready()
                .unwrap()
                .persisted()[0]
                .content,
            "original"
        );
    }

    #[test]
    fn save_transitions_reject_old_baselines_and_different_problem_indices() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "A\r\n")])],
        )
        .unwrap();
        app.begin_selected_user_input_edit().unwrap();
        app.edit_user_input_insert("C");
        let stale = app.user_input_save_snapshot().unwrap();
        assert_eq!(stale.baseline.as_deref(), Some("A\r\n"));
        app.reconcile_persisted_user_input_save_failure(
            &stale,
            vec![PersistedUserInputState {
                id: 3,
                content: "B\r\n".to_string(),
            }],
            "conflict".to_string(),
        )
        .unwrap();
        // Buffer, target, and dirty state did not change. Only the baseline did.
        let current = app.user_input_save_snapshot().unwrap();
        assert_eq!(current.content, stale.content);
        assert_eq!(current.target, stale.target);
        assert_eq!(current.dirty, stale.dirty);
        assert_eq!(current.baseline.as_deref(), Some("B\r\n"));
        assert_eq!(
            app.complete_persisted_user_input_save(&stale, None),
            Err(UserInputSaveTransitionError::StaleSnapshot)
        );
        assert_eq!(
            app.fail_user_input_save(&stale, "stale error".to_string(), None),
            Err(UserInputSaveTransitionError::StaleSnapshot)
        );
        let mut other_problem = current.clone();
        other_problem.problem_index.push('X');
        assert_eq!(
            app.complete_persisted_user_input_save(&other_problem, None),
            Err(UserInputSaveTransitionError::StaleSnapshot)
        );
        assert_eq!(
            app.selected_user_input_edit().unwrap().save_error(),
            Some("conflict")
        );
        assert_eq!(
            app.user_input_save_snapshot().unwrap().baseline,
            current.baseline
        );
        assert_eq!(
            app.complete_persisted_user_input_save(&current, None),
            Ok(true)
        );
    }

    #[test]
    fn missing_persisted_user_input_edit_has_an_explicit_result() {
        let mut state = UserInputReadyState::new(vec![PersistedUserInputState {
            id: 1,
            content: "one".to_string(),
        }]);

        assert_eq!(
            state.begin_persisted_edit(3),
            Err(UserInputEditStartError::PersistedInputNotFound(3))
        );
        assert!(state.edit().is_none());
    }

    #[test]
    fn user_input_runtime_state_is_problem_local() {
        let mut app = WatchApp::new_with_session_data(
            &contest(2),
            vec![0, 0],
            vec![None, None],
            vec![
                loaded_user_inputs(&[(1, "A persisted\n")]),
                loaded_user_inputs(&[(3, "B persisted\r\n")]),
            ],
        )
        .unwrap();

        app.problems[0]
            .user_inputs
            .ready_mut()
            .unwrap()
            .begin_draft()
            .unwrap();
        app.problems[1]
            .user_inputs
            .ready_mut()
            .unwrap()
            .begin_persisted_edit(3)
            .unwrap();
        app.problems[1]
            .user_inputs
            .ready_mut()
            .unwrap()
            .edit_mut()
            .unwrap()
            .replace_buffer("B edited\r\n".to_string());

        let a = app.problems[0].user_inputs.ready().unwrap();
        assert_eq!(a.edit().unwrap().target(), UserInputEditTarget::Draft);
        assert_eq!(a.persisted()[0].content, "A persisted\n");
        let b = app.problems[1].user_inputs.ready().unwrap();
        assert_eq!(
            b.edit().unwrap().target(),
            UserInputEditTarget::Persisted(3)
        );
        assert_eq!(b.persisted()[0].content, "B persisted\r\n");
        assert_eq!(b.edit_is_dirty(), Some(true));
    }

    #[test]
    fn fresh_watch_app_does_not_retain_user_input_draft_or_edit_state() {
        let contest = contest(2);
        let session_inputs = || {
            vec![
                loaded_user_inputs(&[(1, "A persisted\n")]),
                loaded_user_inputs(&[(3, "B persisted\r\n")]),
            ]
        };
        let mut old = WatchApp::new_with_session_data(
            &contest,
            vec![0, 0],
            vec![None, None],
            session_inputs(),
        )
        .unwrap();
        old.problems[0]
            .user_inputs
            .ready_mut()
            .unwrap()
            .begin_draft()
            .unwrap();
        old.problems[1]
            .user_inputs
            .ready_mut()
            .unwrap()
            .begin_persisted_edit(3)
            .unwrap();

        let fresh = WatchApp::new_with_session_data(
            &contest,
            vec![0, 0],
            vec![None, None],
            session_inputs(),
        )
        .unwrap();

        assert!(
            fresh.problems.iter().all(|problem| problem
                .user_inputs
                .ready()
                .unwrap()
                .edit()
                .is_none())
        );
        assert_eq!(
            fresh.problems[0].user_inputs.ready().unwrap().persisted()[0].content,
            "A persisted\n"
        );
        assert_eq!(
            fresh.problems[1].user_inputs.ready().unwrap().persisted()[0].content,
            "B persisted\r\n"
        );
    }

    #[test]
    fn samples_stress_and_user_inputs_share_semantic_navigation_without_changing_test_counts() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![2],
            vec![Some(Sample {
                input: "stress input\n".to_string(),
                output: "stress output\n".to_string(),
            })],
            vec![loaded_user_inputs(&[(1, "one\n"), (3, "three\n")])],
        )
        .unwrap();

        assert_eq!(app.problems[0].total_cases, 3);
        assert_eq!(app.problems[0].run.cases.len(), 0);
        assert_case_selection(&app, Some(CaseSelection::Test(0)));
        assert_eq!(app.problems[0].detail_mode, DetailMode::Samples);

        assert!(app.next_case());
        assert_case_selection(&app, Some(CaseSelection::Test(1)));
        assert!(app.next_case());
        assert_case_selection(&app, Some(CaseSelection::Test(2)));
        assert!(app.next_case());
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(1))),
        );
        assert!(app.next_case());
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(3))),
        );
        assert!(app.next_case());
        assert_case_selection(&app, Some(CaseSelection::Test(0)));

        assert!(app.previous_case());
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(3))),
        );
        assert_eq!(app.problems[0].total_cases, 3);
        assert!(app.problems[0].run.cases.is_empty());

        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(3))),
        );
        assert!(app.next_case());
        assert_case_selection(&app, Some(CaseSelection::Test(0)));
        assert!(app.queue_stress(0, 1).is_some());
        assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);
        assert!(app.next_case());
        assert_eq!(app.problems[0].detail_mode, DetailMode::Samples);
        assert_case_selection(&app, Some(CaseSelection::Test(1)));
    }

    #[test]
    fn stress_setup_state_is_per_problem_and_does_not_allocate_a_run() {
        let mut app = WatchApp::new(&contest(2), vec![1, 1]).unwrap();

        assert!(app.set_stress_setup_required(0, true, false));
        assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);
        assert_eq!(app.problems[0].stress.id, None);
        assert_eq!(app.problems[0].stress.phase, StressPhase::Idle);
        assert_eq!(app.problems[1].stress_setup, StressSetupState::None);

        assert!(app.select_problem(1));
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            StressSetupState::None
        );
        assert!(app.select_problem(0));
        assert_eq!(
            app.current_problem().unwrap().stress_setup,
            StressSetupState::Required {
                generator_missing: true,
                brute_missing: false,
            }
        );
    }

    #[test]
    fn queuing_real_stress_clears_setup_guidance_and_uses_the_first_real_run_id() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.set_stress_setup_initialized(0));
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));

        let request = app.queue_stress(0, 123).unwrap();

        assert_eq!(request.run_id, 1);
        assert_eq!(app.problems[0].stress_setup, StressSetupState::None);
        assert_eq!(app.problems[0].stress.phase, StressPhase::Queued);
    }

    fn collapse_all_folds(app: &mut WatchApp) {
        for kind in [
            DetailSectionKind::Input,
            DetailSectionKind::Expected,
            DetailSectionKind::Actual,
            DetailSectionKind::Stderr,
        ] {
            app.toggle_detail_section(kind);
            assert!(app.detail_fold_state().is_collapsed(kind), "{kind:?}");
        }
    }

    fn foldable_sample_app(language: Language) -> WatchApp {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        let path = match language {
            Language::Cpp => PathBuf::from("A.cpp"),
            Language::Python => PathBuf::from("A.py"),
        };
        assert!(app.source_changed(0, path, language));
        let request = app.queue_run(0).unwrap();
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
                input: "input".to_string(),
                expected: "expected".to_string(),
                actual: "actual".to_string(),
            },
        ));
        app
    }

    #[test]
    fn fold_state_starts_expanded() {
        let app = WatchApp::new(&contest(1), vec![2]).unwrap();
        assert_all_folds_expanded(&app);
    }

    #[test]
    fn explicit_rerun_replaces_the_displayed_result_and_resets_all_folds() {
        let mut app = foldable_sample_app(Language::Python);
        collapse_all_folds(&mut app);

        assert!(app.queue_run(0).is_some());

        assert_all_folds_expanded(&app);
        assert!(detail_text(&app).contains("Queued..."));
    }

    #[test]
    fn source_save_rerun_resets_all_folds_when_it_replaces_the_current_result() {
        let mut app = foldable_sample_app(Language::Python);
        collapse_all_folds(&mut app);
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        assert!(
            app.detail_fold_state()
                .is_collapsed(DetailSectionKind::Actual)
        );

        assert!(app.queue_run(0).is_some());

        assert_all_folds_expanded(&app);
    }

    #[test]
    fn sample_problem_and_samples_stress_navigation_reset_all_folds() {
        let mut app = WatchApp::new_with_stress_cases(
            &contest(2),
            vec![2, 1],
            vec![
                Some(Sample {
                    input: "persisted input".to_string(),
                    output: "persisted output".to_string(),
                }),
                None,
            ],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));

        collapse_all_folds(&mut app);
        assert!(app.next_case());
        assert_all_folds_expanded(&app);

        collapse_all_folds(&mut app);
        assert!(app.select_problem(1));
        assert_all_folds_expanded(&app);

        assert!(app.select_problem(0));
        collapse_all_folds(&mut app);
        assert!(app.queue_stress(0, 123).is_some());
        assert_all_folds_expanded(&app);

        collapse_all_folds(&mut app);
        assert!(app.next_case());
        assert_all_folds_expanded(&app);

        collapse_all_folds(&mut app);
        assert!(app.previous_case());
        assert_all_folds_expanded(&app);
        assert_eq!(app.selected_case(), 0);

        collapse_all_folds(&mut app);
        assert!(app.previous_case());
        assert_eq!(app.selected_case(), 2, "persisted Stress case is last");
        assert_all_folds_expanded(&app);

        collapse_all_folds(&mut app);
        assert!(app.next_case());
        assert_eq!(app.selected_case(), 0);
        assert_all_folds_expanded(&app);
    }

    #[test]
    fn problem_navigation_wraps_in_both_directions() {
        let mut app = WatchApp::new(&contest(3), vec![1, 1, 1]).unwrap();

        app.previous_problem();
        assert_eq!(app.current_problem().unwrap().index, "C");
        app.next_problem();
        assert_eq!(app.current_problem().unwrap().index, "A");
        app.next_problem();
        assert_eq!(app.current_problem().unwrap().index, "B");
        assert_selection_invariant(&app);
    }

    #[test]
    fn case_navigation_wraps_in_both_directions() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        app.previous_case();
        assert_eq!(app.selected_case(), 2);
        app.next_case();
        assert_eq!(app.selected_case(), 0);
        app.next_case();
        assert_eq!(app.selected_case(), 1);
        assert_selection_invariant(&app);
    }

    #[test]
    fn saved_stress_case_is_part_of_case_navigation() {
        let mut app = WatchApp::new_with_stress_cases(
            &contest(1),
            vec![2],
            vec![Some(Sample {
                input: "1 2\n".to_string(),
                output: "3\n".to_string(),
            })],
        )
        .unwrap();

        assert_eq!(app.problems[0].sample_cases, 2);
        assert_eq!(app.problems[0].total_cases, 3);
        app.previous_case();
        assert_eq!(app.selected_case(), 2);
        app.next_case();
        assert_eq!(app.selected_case(), 0);
    }

    #[test]
    fn samples_and_non_contiguous_user_input_ids_navigate_in_both_directions() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![1],
            vec![None],
            vec![loaded_user_inputs(&[
                (8, "eight"),
                (1, "one"),
                (3, "three"),
            ])],
        )
        .unwrap();

        for expected in [
            CaseSelection::UserInput(UserInputSelection::Persisted(1)),
            CaseSelection::UserInput(UserInputSelection::Persisted(3)),
            CaseSelection::UserInput(UserInputSelection::Persisted(8)),
            CaseSelection::Test(0),
        ] {
            assert!(app.next_case());
            assert_case_selection(&app, Some(expected));
        }

        for expected in [
            CaseSelection::UserInput(UserInputSelection::Persisted(8)),
            CaseSelection::UserInput(UserInputSelection::Persisted(3)),
            CaseSelection::UserInput(UserInputSelection::Persisted(1)),
            CaseSelection::Test(0),
        ] {
            assert!(app.previous_case());
            assert_case_selection(&app, Some(expected));
        }
    }

    #[test]
    fn zero_samples_selects_user_input_and_no_selectable_cases_selects_nothing() {
        let mut user_input_only = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(3, "three")])],
        )
        .unwrap();
        assert_case_selection(
            &user_input_only,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(3))),
        );
        assert!(!user_input_only.next_case());
        assert!(!user_input_only.previous_case());

        let mut empty = WatchApp::new(&contest(1), vec![0]).unwrap();
        assert_case_selection(&empty, None);
        assert!(!empty.next_case());
        assert!(!empty.previous_case());
        assert_case_selection(&empty, None);
    }

    #[test]
    fn draft_is_the_last_semantic_item_without_becoming_a_test_case() {
        let mut ready = UserInputReadyState::new(vec![PersistedUserInputState {
            id: 3,
            content: "three".to_string(),
        }]);
        ready.begin_draft().unwrap();
        ready
            .edit_mut()
            .unwrap()
            .replace_buffer("draft\r\nbody\r\n".to_string());
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![1],
            vec![None],
            vec![UserInputState::Ready(ready)],
        )
        .unwrap();

        assert!(app.previous_case());
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Draft)),
        );
        assert_eq!(app.current_problem().unwrap().total_cases, 1);
        assert!(app.current_problem().unwrap().run.cases.is_empty());
    }

    #[test]
    fn problem_switch_selects_the_destination_first_semantic_item() {
        let mut app = WatchApp::new_with_session_data(
            &contest(3),
            vec![2, 0, 0],
            vec![None, None, None],
            vec![
                UserInputState::default(),
                loaded_user_inputs(&[(8, "eight")]),
                UserInputState::default(),
            ],
        )
        .unwrap();
        assert!(app.next_case());

        assert!(app.select_problem(1));
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8))),
        );
        assert!(app.select_problem(2));
        assert_case_selection(&app, None);
        assert!(app.select_problem(0));
        assert_case_selection(&app, Some(CaseSelection::Test(0)));
    }

    #[test]
    fn changing_problem_resets_selected_case() {
        let mut app = WatchApp::new(&contest(2), vec![3, 5]).unwrap();

        app.previous_case();
        assert_eq!(app.selected_case(), 2);

        app.next_problem();

        assert_eq!(app.current_problem().unwrap().index, "B");
        assert_eq!(app.selected_case(), 0);
        assert_selection_invariant(&app);
    }

    #[test]
    fn changing_to_a_problem_without_samples_resets_the_case() {
        let mut app = WatchApp::new(&contest(2), vec![3, 0]).unwrap();
        app.previous_case();

        assert!(app.select_problem(1));
        assert_eq!(app.selected_case(), 0);
        app.next_case();
        app.previous_case();
        assert_eq!(app.selected_case(), 0);
        assert_selection_invariant(&app);
    }

    #[test]
    fn no_problems_is_safe_for_all_navigation() {
        let mut app = WatchApp::new(&contest(0), vec![]).unwrap();

        app.next_problem();
        app.previous_problem();
        app.next_case();
        app.previous_case();

        assert!(app.current_problem().is_none());
        assert!(!app.select_problem(0));
        assert_selection_invariant(&app);
    }

    #[test]
    fn one_problem_and_one_sample_remain_selected() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        app.next_problem();
        app.previous_problem();
        app.next_case();
        app.previous_case();

        assert_eq!(app.current_problem().unwrap().index, "A");
        assert_eq!(app.selected_case(), 0);
        assert_selection_invariant(&app);
    }

    #[test]
    fn sample_count_length_mismatch_is_rejected() {
        for sample_counts in [vec![1], vec![1, 2, 3]] {
            let error = WatchApp::new(&contest(2), sample_counts).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("lengths differ"));
        }
    }

    #[test]
    fn debug_toggle_and_quit_update_only_their_state() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        assert!(!app.debug_enabled());
        app.toggle_debug();
        assert!(app.debug_enabled());
        app.toggle_debug();
        assert!(!app.debug_enabled());

        assert!(!app.should_quit());
        app.quit();
        assert!(app.should_quit());
        assert_selection_invariant(&app);
    }
    #[test]
    fn source_change_selects_problem_and_resets_case() {
        let mut app = WatchApp::new(&contest(2), vec![3, 3]).unwrap();

        app.previous_case();
        assert_eq!(app.selected_case(), 2);

        assert!(app.source_changed(1, PathBuf::from("B.cpp"), Language::Cpp,));

        assert_eq!(app.current_problem().unwrap().index, "B");
        assert_eq!(app.selected_case(), 0);

        let source = app.current_problem().unwrap().source.as_ref().unwrap();

        assert_eq!(source.path, PathBuf::from("B.cpp"));
        assert_eq!(source.language(), Language::Cpp);

        assert_selection_invariant(&app);
    }

    #[test]
    fn a_save_of_the_shown_problem_keeps_the_selected_case() {
        let samples = 3;
        let mut app = WatchApp::new_with_session_data(
            &contest(2),
            vec![samples; 2],
            vec![
                Some(crate::model::Sample {
                    input: "1".into(),
                    output: "2".into(),
                }),
                None,
            ],
            vec![loaded_user_inputs(&[(7, "stdin")]), loaded_user_inputs(&[])],
        )
        .unwrap();
        let cpp = || PathBuf::from("A.cpp");
        for selection in [
            CaseSelection::Test(0),
            CaseSelection::Test(2),
            // The saved Stress case, and a User Input.
            CaseSelection::Test(samples),
            CaseSelection::UserInput(UserInputSelection::Persisted(7)),
        ] {
            app.case_selection = Some(selection);
            assert!(app.source_changed(0, cpp(), Language::Cpp));
            assert_case_selection(&app, Some(selection));
            // The test that the save starts leaves it as well.
            assert!(app.queue_run(0).is_some());
            assert_case_selection(&app, Some(selection));
            // So does a save of another file of the problem.
            assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
            assert_case_selection(&app, Some(selection));
        }

        // Opening a file is not a save.
        app.case_selection = Some(CaseSelection::Test(2));
        assert!(app.source_opened(
            0,
            SourceState::new(cpp(), SourceName::primary_fixture("A", Language::Cpp)).unwrap()
        ));
        assert_case_selection(&app, Some(CaseSelection::Test(0)));

        // A save of another problem shows that one from its first sample, and so does a save while
        // Stress is shown.
        app.case_selection = Some(CaseSelection::Test(2));
        assert!(app.source_changed(1, PathBuf::from("B.cpp"), Language::Cpp));
        assert_eq!(app.selected_problem(), Some(1));
        assert_case_selection(&app, Some(CaseSelection::Test(0)));
        app.case_selection = Some(CaseSelection::Test(2));
        app.problems[1].set_detail_mode(DetailMode::Stress);
        assert!(app.source_changed(1, PathBuf::from("B.cpp"), Language::Cpp));
        assert_case_selection(&app, Some(CaseSelection::Test(0)));
    }

    #[test]
    fn a_save_of_the_shown_problem_keeps_an_edited_user_input() {
        for persisted in [true, false] {
            let mut app = WatchApp::new_with_session_data(
                &contest(1),
                vec![2],
                vec![None],
                vec![loaded_user_inputs(&[(7, "stdin")])],
            )
            .unwrap();
            assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));
            if persisted {
                app.case_selection =
                    Some(CaseSelection::UserInput(UserInputSelection::Persisted(7)));
                assert!(app.begin_selected_user_input_edit().unwrap());
            } else {
                assert!(app.begin_new_user_input().unwrap());
            }
            assert!(app.edit_user_input_insert("typed "));
            let selected = app.case_selection();
            let typed = app.selected_user_input_edit().unwrap().buffer().to_owned();
            assert!(typed.contains("typed "));
            for source in ["A.cpp", "A.py"] {
                let language = SourceName::fixture(&["A"], source).language();
                assert!(app.source_changed(0, PathBuf::from(source), language));
                assert!(app.queue_run(0).is_some());
                assert_case_selection(&app, selected);
                assert_eq!(app.selected_user_input_edit().unwrap().buffer(), typed);
            }
        }
    }

    #[test]
    fn a_source_that_is_removed_and_written_again_keeps_the_selected_case() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();
        let path = PathBuf::from("A.cpp");
        assert!(app.source_changed(0, path.clone(), Language::Cpp));
        app.case_selection = Some(CaseSelection::Test(1));

        let name = SourceName::primary_fixture("A", Language::Cpp);
        assert!(app.source_removed(0, &path, &name).is_some());
        assert!(app.current_problem().unwrap().source.is_none());
        assert_case_selection(&app, Some(CaseSelection::Test(1)));

        assert!(app.source_changed(0, path, Language::Cpp));
        assert!(app.current_problem().unwrap().source.is_some());
        assert_case_selection(&app, Some(CaseSelection::Test(1)));
    }

    #[test]
    fn latest_source_change_replaces_previous_source() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp,));

        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python,));

        let source = app.current_problem().unwrap().source.as_ref().unwrap();

        assert_eq!(source.path, PathBuf::from("A.py"));
        assert_eq!(source.language(), Language::Python);
    }

    #[test]
    fn invalid_source_change_is_ignored() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        assert!(!app.source_changed(100, PathBuf::from("Z.cpp"), Language::Cpp,));

        assert_eq!(app.current_problem().unwrap().index, "A");
        assert!(app.current_problem().unwrap().source.is_none());
        assert_selection_invariant(&app);
    }
    #[test]
    fn queue_run_uses_latest_source_and_marks_problem_queued() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let request = app.queue_run(0).unwrap();

        assert_eq!(request.run_id, 1);
        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
        assert!(!request.debug);

        let run = &app.current_problem().unwrap().run;

        assert_eq!(run.id, Some(1));
        assert_eq!(run.phase, RunPhase::Queued);
        assert_eq!(run.language(), Some(Language::Cpp));
    }

    #[test]
    fn queue_run_assigns_increasing_run_ids() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let first = app.queue_run(0).unwrap();
        let second = app.queue_run(0).unwrap();

        assert_eq!(first.run_id, 1);
        assert_eq!(second.run_id, 2);

        assert_eq!(app.current_problem().unwrap().run.id, Some(2));
    }

    #[test]
    fn queue_run_enables_debug_only_for_cpp() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        app.toggle_debug();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let cpp = app.queue_run(0).unwrap();
        assert!(cpp.debug);
        assert!(app.current_problem().unwrap().run.debug);

        app.source_changed(0, PathBuf::from("A.py"), Language::Python);

        let python = app.queue_run(0).unwrap();
        assert!(!python.debug);
        assert!(!app.current_problem().unwrap().run.debug);
    }

    #[test]
    fn queue_run_without_source_returns_none() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();

        assert!(app.queue_run(0).is_none());
        assert_eq!(app.current_problem().unwrap().run.phase, RunPhase::Idle);
    }
    #[test]
    fn run_messages_advance_cpp_run_to_finished() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let request = app.queue_run(0).unwrap();

        assert!(app.run_started(0, request.run_id));

        assert_eq!(
            app.current_problem().unwrap().run.phase,
            RunPhase::Compiling
        );

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 3 },
        ));

        assert_eq!(app.current_problem().unwrap().run.phase, RunPhase::Running);

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunFinished {
                accepted: 3,
                total_cases: 3,
            },
        ));

        let run = &app.current_problem().unwrap().run;

        assert_eq!(run.phase, RunPhase::Finished);
        assert_eq!(run.accepted, 3);
        assert_eq!(run.total_cases, 3);
    }
    #[test]
    fn stale_run_messages_are_ignored() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let old = app.queue_run(0).unwrap();
        let current = app.queue_run(0).unwrap();

        assert!(!app.run_started(0, old.run_id));

        assert_eq!(app.current_problem().unwrap().run.id, Some(current.run_id));

        assert_eq!(app.current_problem().unwrap().run.phase, RunPhase::Queued);

        assert!(!app.run_event(
            0,
            old.run_id,
            TestEvent::TestRunFinished {
                accepted: 3,
                total_cases: 3,
            },
        ));
        assert!(!app.run_completed(0, old.run_id));
        assert!(!app.run_failed(0, old.run_id, "old failure".to_string()));

        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.id, Some(current.run_id));
        assert_eq!(run.phase, RunPhase::Queued);
        assert!(run.error.is_none());
    }
    #[test]
    fn completed_does_not_overwrite_compile_error() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let request = app.queue_run(0).unwrap();

        app.run_started(0, request.run_id);

        app.run_event(
            0,
            request.run_id,
            TestEvent::CompileFailed {
                stderr: "compile error".to_string(),
            },
        );

        assert!(!app.run_completed(0, request.run_id));

        let run = &app.current_problem().unwrap().run;

        assert_eq!(run.phase, RunPhase::CompileError);

        assert_eq!(
            run.error.as_ref().map(|text| text.as_str()),
            Some("compile error")
        );
    }

    #[test]
    fn terminal_run_states_ignore_late_messages() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::CompileTimedOut {
                elapsed: std::time::Duration::from_secs(1),
            },
        ));

        assert!(!app.run_started(0, request.run_id));
        assert!(!app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 3 },
        ));
        assert!(!app.run_completed(0, request.run_id));
        assert!(!app.run_failed(0, request.run_id, "late failure".to_string()));

        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.phase, RunPhase::CompileTimedOut);
        assert!(run.error.is_none());
    }

    #[test]
    fn fatal_run_error_transitions_only_an_active_run_to_failed() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();

        assert!(app.run_started(0, request.run_id));
        assert!(app.run_failed(0, request.run_id, "runner failed".to_string()));
        assert!(!app.run_completed(0, request.run_id));

        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.phase, RunPhase::Failed);
        assert_eq!(
            run.error.as_ref().map(|text| text.as_str()),
            Some("runner failed")
        );
    }

    #[test]
    fn no_samples_is_terminal_and_is_not_overwritten_by_completed() {
        let mut app = WatchApp::new(&contest(1), vec![2]).unwrap();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();
        app.previous_case();
        app.scroll_detail_down(10);

        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(0, request.run_id, TestEvent::NoSamples));
        assert!(!app.run_completed(0, request.run_id));

        let run = &app.current_problem().unwrap().run;
        assert_eq!(run.phase, RunPhase::NoSamples);
        assert_eq!(run.accepted, 0);
        assert_eq!(run.total_cases, 0);
        assert!(run.cases.is_empty());
        assert_eq!(app.current_problem().unwrap().total_cases, 0);
        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 0);
    }
    #[test]
    fn case_events_are_stored_for_sample_detail() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let request = app.queue_run(0).unwrap();

        assert!(app.run_started(0, request.run_id));

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 3 },
        ));

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 2,
                elapsed: Duration::from_millis(6),
            },
        ));

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseComparison {
                number: 2,
                input: "1\n".to_owned(),
                expected: "Yes\n".to_owned(),
                actual: "No\n".to_owned(),
            },
        ));

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseStderr {
                number: 2,
                stderr: "debug: answer = No\n".to_string(),
            },
        ));

        let case = &app.current_problem().unwrap().run.cases[1];

        assert_eq!(case.verdict, CaseVerdict::WrongAnswer);
        assert_eq!(case.elapsed, Some(Duration::from_millis(6)));
        assert_eq!(case.input.as_ref().map(|text| text.as_str()), Some("1\n"));
        assert_eq!(
            case.expected.as_ref().map(|text| text.as_str()),
            Some("Yes\n")
        );
        assert_eq!(case.actual.as_ref().map(|text| text.as_str()), Some("No\n"));
        assert_eq!(
            case.stderr.as_ref().map(|text| text.as_str()),
            Some("debug: answer = No\n")
        );
    }

    #[test]
    fn event_strings_move_into_shared_raw_state_without_copying_their_buffers() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));

        let expected = "expected ".repeat(10_000);
        let actual = "actual ".repeat(10_000);
        let stderr = "stderr ".repeat(10_000);
        let input = "input ".repeat(10_000);
        let input_ptr = input.as_ptr();
        let expected_ptr = expected.as_ptr();
        let actual_ptr = actual.as_ptr();
        let stderr_ptr = stderr.as_ptr();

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
                input,
                expected,
                actual,
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseStderr { number: 1, stderr },
        ));

        let case = &app.current_problem().unwrap().run.cases[0];
        let input: &Arc<String> = case.input.as_ref().unwrap();
        let expected: &Arc<String> = case.expected.as_ref().unwrap();
        let actual: &Arc<String> = case.actual.as_ref().unwrap();
        let stderr: &Arc<String> = case.stderr.as_ref().unwrap();
        assert_eq!(input.as_ptr(), input_ptr);
        assert_eq!(expected.as_ptr(), expected_ptr);
        assert_eq!(actual.as_ptr(), actual_ptr);
        assert_eq!(stderr.as_ptr(), stderr_ptr);

        let mut compile_app = WatchApp::new(&contest(1), vec![1]).unwrap();
        compile_app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let compile = compile_app.queue_run(0).unwrap();
        assert!(compile_app.run_started(0, compile.run_id));
        let compiler_output = "compiler output ".repeat(10_000);
        let compiler_output_ptr = compiler_output.as_ptr();
        assert!(compile_app.run_event(
            0,
            compile.run_id,
            TestEvent::CompileFailed {
                stderr: compiler_output,
            },
        ));
        assert_eq!(
            compile_app
                .current_problem()
                .unwrap()
                .run
                .error
                .as_ref()
                .unwrap()
                .as_ptr(),
            compiler_output_ptr
        );

        let mut failed_app = WatchApp::new(&contest(1), vec![1]).unwrap();
        failed_app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let failed = failed_app.queue_run(0).unwrap();
        let error = "run error ".repeat(10_000);
        let error_ptr = error.as_ptr();
        assert!(failed_app.run_failed(0, failed.run_id, error));
        assert_eq!(
            failed_app
                .current_problem()
                .unwrap()
                .run
                .error
                .as_ref()
                .unwrap()
                .as_ptr(),
            error_ptr
        );
    }

    #[test]
    fn stderr_before_verdict_is_preserved_and_duplicate_verdict_does_not_overwrite() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseStderr {
                number: 1,
                stderr: "debug first\n".to_string(),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(4),
            },
        ));
        assert!(!app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 1,
                elapsed: Duration::from_millis(5),
            },
        ));

        let case = &app.current_problem().unwrap().run.cases[0];
        assert_eq!(case.verdict, CaseVerdict::Accepted);
        assert_eq!(
            case.stderr.as_ref().map(|text| text.as_str()),
            Some("debug first\n")
        );
        assert!(case.expected.is_none());
        assert!(case.actual.is_none());
    }

    #[test]
    fn duplicate_test_run_started_cannot_clear_case_results() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseTimedOut {
                number: 1,
                elapsed: Duration::from_secs(2),
            },
        ));

        assert!(!app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert_eq!(
            app.current_problem().unwrap().run.cases[0].verdict,
            CaseVerdict::TimedOut
        );
    }

    #[test]
    fn test_run_started_synchronizes_case_navigation_with_the_worker_count() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();
        app.previous_case();
        app.scroll_detail_down(20);
        assert_eq!(app.selected_case(), 2);

        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert_eq!(app.selected_case(), 2);
        app.scroll_detail_down(20);

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));

        let problem = app.current_problem().unwrap();
        assert_eq!(problem.total_cases, 1);
        assert_eq!(problem.run.total_cases, 1);
        assert_eq!(problem.run.cases.len(), 1);
        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn case_events_before_test_run_started_or_after_finish_are_ignored() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));

        let accepted = TestEvent::TestCaseAccepted {
            number: 1,
            elapsed: Duration::from_millis(1),
        };
        assert!(!app.run_event(0, request.run_id, accepted.clone()));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunFinished {
                accepted: 0,
                total_cases: 1,
            },
        ));
        assert!(!app.run_event(0, request.run_id, accepted));
        assert_eq!(
            app.current_problem().unwrap().run.cases[0].verdict,
            CaseVerdict::Pending
        );
    }
    #[test]
    fn queueing_new_run_clears_previous_case_results() {
        let mut app = WatchApp::new(&contest(1), vec![2]).unwrap();

        app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp);

        let first = app.queue_run(0).unwrap();

        app.run_started(0, first.run_id);

        app.run_event(
            0,
            first.run_id,
            TestEvent::TestRunStarted { total_cases: 2 },
        );

        app.run_event(
            0,
            first.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 1,
                elapsed: Duration::from_millis(5),
            },
        );

        assert_eq!(
            app.current_problem().unwrap().run.cases[0].verdict,
            CaseVerdict::WrongAnswer
        );

        let second = app.queue_run(0).unwrap();

        let run = &app.current_problem().unwrap().run;

        assert_eq!(run.id, Some(second.run_id));
        assert_eq!(run.cases.len(), 2);

        assert!(
            run.cases
                .iter()
                .all(|case| case.verdict == CaseVerdict::Pending)
        );
    }
    #[test]
    fn detail_scroll_moves_and_saturates_at_zero() {
        let mut app = WatchApp::new(&contest(1), vec![3]).unwrap();

        assert_eq!(app.detail_scroll(), 0);

        assert!(app.scroll_detail_down(3));
        assert_eq!(app.detail_scroll(), 3);

        assert!(app.scroll_detail_down(4));
        assert_eq!(app.detail_scroll(), 7);

        assert!(app.scroll_detail_up(2));
        assert_eq!(app.detail_scroll(), 5);

        assert!(app.scroll_detail_up(100));
        assert_eq!(app.detail_scroll(), 0);

        assert!(!app.scroll_detail_up(1));
        assert_eq!(app.detail_scroll(), 0);

        assert!(app.scroll_detail_down(100_000));
        assert_eq!(app.detail_scroll(), 100_000);

        assert!(app.scroll_detail_down(usize::MAX));
        assert_eq!(app.detail_scroll(), usize::MAX);
        assert!(!app.scroll_detail_down(1));
    }
    #[test]
    fn navigation_and_new_run_reset_detail_scroll() {
        let mut app = WatchApp::new(&contest(2), vec![3, 3]).unwrap();

        app.scroll_detail_down(10);
        assert_eq!(app.detail_scroll(), 10);

        assert!(app.next_case());
        assert_eq!(app.detail_scroll(), 0);

        app.scroll_detail_down(10);

        assert!(app.next_problem());
        assert_eq!(app.detail_scroll(), 0);

        app.scroll_detail_down(10);

        app.source_changed(1, PathBuf::from("B.cpp"), Language::Cpp);

        assert_eq!(app.detail_scroll(), 0);

        app.scroll_detail_down(10);

        app.queue_run(1).unwrap();

        assert_eq!(app.detail_scroll(), 0);
    }

    #[test]
    fn detail_revision_tracks_visible_detail_changes_but_not_scroll_or_background_cases() {
        let mut app = WatchApp::new(&contest(2), vec![2, 1]).unwrap();
        let initial = app.detail_revision();

        app.scroll_detail_down(10);
        app.toggle_samples_pane();
        app.toggle_debug();
        assert_eq!(app.detail_revision(), initial);

        app.source_changed(1, PathBuf::from("B.py"), Language::Python);
        app.source_changed(0, PathBuf::from("A.py"), Language::Python);
        let selected_revision = app.detail_revision();
        assert!(selected_revision > initial);

        let background = app.queue_run(1).unwrap();
        assert_eq!(app.detail_revision(), selected_revision);
        assert!(app.run_started(1, background.run_id));
        assert!(app.run_event(
            1,
            background.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            1,
            background.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert_eq!(app.detail_revision(), selected_revision);

        let selected = app.queue_run(0).unwrap();
        let queued_revision = app.detail_revision();
        assert!(queued_revision > selected_revision);
        assert!(app.run_started(0, selected.run_id));
        let started_revision = app.detail_revision();
        assert!(started_revision > queued_revision);
        assert!(app.run_event(
            0,
            selected.run_id,
            TestEvent::TestRunStarted { total_cases: 2 },
        ));
        let test_revision = app.detail_revision();
        assert!(test_revision > started_revision);

        assert!(app.run_event(
            0,
            selected.run_id,
            TestEvent::TestCaseAccepted {
                number: 2,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert_eq!(app.detail_revision(), test_revision);

        assert!(app.run_event(
            0,
            selected.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(app.detail_revision() > test_revision);

        let case_revision = app.detail_revision();
        assert!(app.next_case());
        assert!(app.detail_revision() > case_revision);

        let problem_revision = app.detail_revision();
        assert!(app.next_problem());
        assert!(app.detail_revision() > problem_revision);

        let failed_revision = app.detail_revision();
        assert!(app.run_failed(1, background.run_id, "failed".to_string()));
        assert!(app.detail_revision() > failed_revision);

        let completed = app.queue_run(1).unwrap();
        let queued_revision = app.detail_revision();
        assert!(app.run_completed(1, completed.run_id));
        assert!(app.detail_revision() > queued_revision);
    }
    #[test]
    fn samples_pane_toggle_is_persistent_ui_state() {
        let mut app = WatchApp::new(&contest(2), vec![3, 3]).unwrap();

        assert!(!app.samples_pane_enabled());
        app.scroll_detail_down(37);

        app.toggle_samples_pane();
        assert!(app.samples_pane_enabled());
        assert_eq!(app.detail_scroll(), 37);

        app.next_problem();
        assert!(app.samples_pane_enabled());

        app.toggle_samples_pane();
        assert!(!app.samples_pane_enabled());
    }

    #[test]
    fn problem_status_mode_defaults_to_samples_and_changes_only_on_manual_toggle() {
        let mut app = WatchApp::new(&contest(2), vec![3, 3]).unwrap();
        assert_eq!(app.problem_status_mode(), ProblemStatusMode::Samples);

        app.toggle_problem_status_mode();
        assert_eq!(app.problem_status_mode(), ProblemStatusMode::Submissions);
        app.next_problem();
        assert_eq!(app.problem_status_mode(), ProblemStatusMode::Submissions);

        app.toggle_problem_status_mode();
        assert_eq!(app.problem_status_mode(), ProblemStatusMode::Samples);
    }

    #[test]
    fn side_pane_models_hidden_samples_and_submissions_without_coupling_mode_to_visibility() {
        let mut app = WatchApp::new(&contest(2), vec![3, 3]).unwrap();
        assert_eq!(
            app.side_pane_state(),
            SidePaneState {
                enabled: false,
                mode: SidePaneMode::Samples,
            }
        );

        app.toggle_side_pane_mode();
        assert_eq!(
            app.side_pane_state(),
            SidePaneState {
                enabled: false,
                mode: SidePaneMode::Submissions,
            }
        );
        app.toggle_side_pane();
        assert_eq!(
            app.side_pane_state(),
            SidePaneState {
                enabled: true,
                mode: SidePaneMode::Submissions,
            }
        );

        app.toggle_side_pane_mode();
        assert_eq!(
            app.side_pane_state(),
            SidePaneState {
                enabled: true,
                mode: SidePaneMode::Samples,
            }
        );
        app.toggle_side_pane();
        assert_eq!(
            app.side_pane_state(),
            SidePaneState {
                enabled: false,
                mode: SidePaneMode::Samples,
            }
        );
    }

    #[test]
    fn detail_scroll_reconciliation_is_an_explicit_absolute_update() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.scroll_detail_down(10);

        assert!(app.reconcile_detail_scroll(42));
        assert_eq!(app.detail_scroll(), 42);
        assert!(!app.reconcile_detail_scroll(42));
    }
    #[test]
    fn selected_problem_returns_current_problem_index() {
        let mut app = WatchApp::new(&contest(2), vec![1, 1]).unwrap();

        assert_eq!(app.selected_problem(), Some(0));

        app.next_problem();

        assert_eq!(app.selected_problem(), Some(1));
    }

    #[test]
    fn compiling_run_can_be_requeued_without_changing_logical_identity() {
        let (mut app, run_id) = queued_cpp_app(3);
        assert!(app.run_started(0, run_id));
        assert_eq!(app.problems[0].run.phase, RunPhase::Compiling);

        assert!(app.run_requeued(0, run_id));

        let run = &app.problems[0].run;
        assert_eq!(run.id, Some(run_id));
        assert_eq!(run.language(), Some(Language::Cpp));
        assert_eq!(run.phase, RunPhase::Queued);
        assert!(!run.test_run_started);
        assert_eq!(run.total_cases, 3);
        assert_eq!(run.cases.len(), 3);
        assert!(
            run.cases
                .iter()
                .all(|case| case.verdict == CaseVerdict::Pending)
        );
    }

    #[test]
    fn running_run_can_restart_with_the_same_run_id_after_requeue() {
        let (mut app, run_id) = queued_cpp_app(2);
        assert!(app.run_started(0, run_id));
        assert!(app.run_event(0, run_id, TestEvent::TestRunStarted { total_cases: 2 },));
        assert_eq!(app.problems[0].run.phase, RunPhase::Running);

        assert!(app.run_requeued(0, run_id));
        assert!(app.run_started(0, run_id));
        assert!(app.run_event(0, run_id, TestEvent::TestRunStarted { total_cases: 2 },));

        let run = &app.problems[0].run;
        assert_eq!(run.id, Some(run_id));
        assert_eq!(run.phase, RunPhase::Running);
        assert!(run.test_run_started);
    }

    #[test]
    fn replacement_by_a_requeued_execution_attempt_resets_all_folds() {
        let (mut app, run_id) = queued_cpp_app(1);
        assert!(app.run_started(0, run_id));
        assert!(app.run_event(0, run_id, TestEvent::TestRunStarted { total_cases: 1 },));
        collapse_all_folds(&mut app);

        assert!(app.run_requeued(0, run_id));

        assert_all_folds_expanded(&app);
    }

    #[test]
    fn requeue_clears_all_partial_attempt_state_and_invalidates_selected_detail() {
        let (mut app, run_id) = queued_cpp_app(2);
        assert!(app.run_started(0, run_id));
        assert!(app.run_event(0, run_id, TestEvent::TestRunStarted { total_cases: 2 },));
        assert!(app.run_event(
            0,
            run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(app.run_event(
            0,
            run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 2,
                elapsed: Duration::from_millis(2),
            },
        ));
        assert!(app.run_event(
            0,
            run_id,
            TestEvent::TestCaseComparison {
                number: 2,
                input: "input".to_owned(),
                expected: "...".to_owned(),
                actual: "...".to_owned(),
            },
        ));
        assert!(app.run_event(
            0,
            run_id,
            TestEvent::TestCaseStderr {
                number: 2,
                stderr: "old stderr\n".to_string(),
            },
        ));
        app.problems[0].run.accepted = 1;
        app.problems[0].run.error = Some(Arc::new("old error".to_string()));
        assert!(app.next_case());
        assert!(app.scroll_detail_down(50_000));
        let revision = app.detail_revision();
        assert!(detail_text(&app).contains("▼ Actual\n"));

        assert!(app.run_requeued(0, run_id));

        let run = &app.problems[0].run;
        assert_eq!(run.phase, RunPhase::Queued);
        assert!(!run.test_run_started);
        assert_eq!(run.accepted, 0);
        assert!(run.error.is_none());
        assert_eq!(run.total_cases, 2);
        assert!(run.cases.iter().all(|case| {
            case.verdict == CaseVerdict::Pending
                && case.elapsed.is_none()
                && case.input.is_none()
                && case.expected.is_none()
                && case.actual.is_none()
                && case.stderr.is_none()
        }));
        assert_eq!(app.selected_case(), 1);
        assert_eq!(app.detail_scroll(), 0);
        assert!(app.detail_revision() > revision);
        let detail = detail_text(&app);
        assert!(detail.contains("Queued..."));
        assert!(!detail.contains("▼ Actual\n"));
        assert!(!detail.contains("old stderr\n"));
    }

    #[test]
    fn stale_requeue_cannot_overwrite_a_newer_logical_run() {
        let (mut app, stale_id) = queued_cpp_app(2);
        assert!(app.run_started(0, stale_id));
        let current = app.queue_run(0).unwrap();
        let revision = app.detail_revision();

        assert!(!app.run_requeued(0, stale_id));

        let run = &app.problems[0].run;
        assert_eq!(run.id, Some(current.run_id));
        assert_eq!(run.phase, RunPhase::Queued);
        assert_eq!(run.language(), Some(current.language()));
        assert_eq!(app.detail_revision(), revision);
    }

    #[test]
    fn terminal_runs_cannot_be_requeued() {
        for phase in [
            RunPhase::Finished,
            RunPhase::CompileError,
            RunPhase::CompileTimedOut,
            RunPhase::NoSamples,
            RunPhase::Cancelled,
            RunPhase::Failed,
        ] {
            let (mut app, run_id) = queued_cpp_app(1);
            app.problems[0].run.phase = phase;
            app.problems[0].run.accepted = 1;
            let revision = app.detail_revision();

            assert!(!app.run_requeued(0, run_id), "phase {phase:?}");
            assert_eq!(app.problems[0].run.phase, phase);
            assert_eq!(app.problems[0].run.accepted, 1);
            assert_eq!(app.detail_revision(), revision);
        }
    }

    #[test]
    fn requeueing_nonselected_problem_does_not_change_selected_presentation_state() {
        let mut app = WatchApp::new(&contest(2), vec![3, 2]).unwrap();
        assert!(app.source_changed(1, PathBuf::from("B.py"), Language::Python));
        let request = app.queue_run(1).unwrap();
        assert!(app.run_started(1, request.run_id));
        assert!(app.run_event(
            1,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 2 },
        ));
        assert!(app.select_problem(0));
        assert!(app.next_case());
        assert!(app.scroll_detail_down(77));
        let revision = app.detail_revision();

        assert!(app.run_requeued(1, request.run_id));

        assert_eq!(app.problems[1].run.phase, RunPhase::Queued);
        assert_eq!(app.selected_problem(), Some(0));
        assert_eq!(app.selected_case(), 1);
        assert_eq!(app.detail_scroll(), 77);
        assert_eq!(app.detail_revision(), revision);
    }

    #[test]
    fn queue_stress_uses_selected_source_and_switches_detail_mode() {
        let mut app = WatchApp::new(&contest(1), vec![2]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));

        let request = app.queue_stress(0, 1234).unwrap();

        assert_eq!(request.target, app.run_target(0));
        assert_eq!(request.language(), Language::Cpp);
        assert!(matches!(
            request.kind,
            RunKind::Stress {
                base_seed: 1234,
                count: None,
            }
        ));
        assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);
        assert_eq!(app.problems[0].stress.phase, StressPhase::Queued);
        assert_eq!(app.problems[0].stress.base_seed, Some(1234));
    }

    #[test]
    fn active_stress_identity_uses_logical_phase_and_run_id() {
        for (phase, expected_active) in [
            (StressPhase::Queued, true),
            (StressPhase::Compiling, true),
            (StressPhase::Running, true),
            (StressPhase::Finished, false),
            (StressPhase::Failed, false),
            (StressPhase::Cancelled, false),
            (StressPhase::Error, false),
            (StressPhase::Idle, false),
        ] {
            let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
            assert!(app.source_changed(0, PathBuf::from("A.cpp"), Language::Cpp));
            let stress = app.queue_stress(0, 123).unwrap();
            app.problems[0].stress.phase = phase;

            assert_eq!(
                app.active_stress_identity(),
                expected_active.then_some((0, stress.run_id)),
                "phase {phase:?}"
            );
        }
    }

    #[test]
    fn active_stress_identity_is_unique_across_public_transitions_and_fails_closed() {
        let mut app = WatchApp::new(&contest(2), vec![1, 1]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        assert!(app.source_changed(1, PathBuf::from("B.py"), Language::Python));

        let first = app.queue_stress(0, 100).unwrap();
        assert_eq!(app.active_stress_identity(), Some((0, first.run_id)));

        let second = app.queue_stress(1, 200).unwrap();
        assert_eq!(app.problems[0].stress.phase, StressPhase::Cancelled);
        assert_eq!(app.problems[0].stress.id, None);
        assert_eq!(app.active_stress_identity(), Some((1, second.run_id)));

        // Even corrupted internal state must never make Stop Stress choose an arbitrary target.
        app.problems[0].stress.id = Some(first.run_id);
        app.problems[0].stress.phase = StressPhase::Running;
        assert_eq!(app.active_stress_identity(), None);
    }

    #[test]
    fn cancelling_active_stress_is_selection_independent_terminal_and_restartable() {
        let mut app = WatchApp::new(&contest(2), vec![1, 1]).unwrap();
        assert!(app.source_changed(1, PathBuf::from("B.py"), Language::Python));
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let first = app.queue_stress(0, 100).unwrap();
        assert!(app.run_started(0, first.run_id));
        assert!(app.stress_event(
            0,
            first.run_id,
            StressEvent::Started {
                base_seed: 100,
                case_limit: None,
            },
        ));
        assert!(app.select_problem(1));

        assert_eq!(app.active_stress_identity(), Some((0, first.run_id)));
        assert!(app.cancel_stress(0, first.run_id));
        assert_eq!(app.selected_problem(), Some(1));
        assert_eq!(app.problems[0].stress.phase, StressPhase::Cancelled);
        assert_eq!(app.problems[1].stress.phase, StressPhase::Idle);
        assert_eq!(app.active_stress_identity(), None);

        assert!(!app.run_started(0, first.run_id));
        assert!(!app.stress_event(
            0,
            first.run_id,
            StressEvent::Started {
                base_seed: 100,
                case_limit: None,
            },
        ));
        assert!(!app.stress_event(
            0,
            first.run_id,
            StressEvent::Progress {
                case_number: 1,
                seed: 100,
                passed: 1,
                elapsed: Duration::from_millis(1),
                cases_per_second: 1_000.0,
            },
        ));
        assert!(!app.stress_event(
            0,
            first.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 1,
                base_seed: 100,
                seed: 100,
                input: "late input".to_string(),
                expected: "late expected".to_string(),
                actual: "late actual".to_string(),
                stderr: "late stderr".to_string(),
                candidate_elapsed: Duration::from_millis(1),
                elapsed: Duration::from_millis(1),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));
        assert!(!app.stress_event(
            0,
            first.run_id,
            StressEvent::Finished {
                cases: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(!app.stress_event(
            0,
            first.run_id,
            StressEvent::Cancelled {
                cases: 1,
                elapsed: Duration::from_millis(1),
            },
        ));
        assert!(!app.run_completed(0, first.run_id));
        assert!(!app.run_failed(0, first.run_id, "late failure".to_string()));
        assert_eq!(app.problems[0].stress.phase, StressPhase::Cancelled);
        assert_eq!(app.problems[0].stress.passed, 0);
        assert!(app.problems[0].stress.failure.is_none());
        assert!(app.problems[0].stress.error.is_none());

        let sample = app.queue_run(1).unwrap();
        assert!(matches!(sample.kind, RunKind::Samples));
        assert!(sample.run_id > first.run_id);
        assert!(app.run_started(1, sample.run_id));
        assert!(app.run_completed(1, sample.run_id));

        let second = app.queue_stress(0, 200).unwrap();
        assert!(second.run_id > sample.run_id);
        assert_eq!(app.active_stress_identity(), Some((0, second.run_id)));
        assert_eq!(app.selected_problem(), Some(1));
        assert!(app.run_started(0, second.run_id));
        assert_eq!(app.problems[0].stress.phase, StressPhase::Running);
    }

    #[test]
    fn stress_attempt_error_transitions_to_error_detail() {
        for (source, language) in [
            (PathBuf::from("A.cpp"), Language::Cpp),
            (PathBuf::from("A.py"), Language::Python),
        ] {
            let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
            assert!(app.source_changed(0, source, language));
            let stress = app.queue_stress(0, 100).unwrap();
            assert!(app.run_started(0, stress.run_id));

            assert!(app.run_failed(0, stress.run_id, "reference program failed".to_string(),));

            assert_eq!(app.problems[0].stress.phase, StressPhase::Error);
            assert_eq!(
                app.problems[0].stress.error.as_deref().map(String::as_str),
                Some("reference program failed")
            );
            let detail = detail_text(&app);
            assert!(detail.contains("STRESS ERROR"));
            assert!(detail.contains("reference program failed"));
        }
    }

    #[test]
    fn switching_between_samples_and_stress_rejects_late_cross_mode_events() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));

        let sample = app.queue_run(0).unwrap();
        assert!(app.run_started(0, sample.run_id));
        let stress = app.queue_stress(0, 100).unwrap();

        assert_eq!(app.problems[0].run.id, None);
        assert_eq!(app.problems[0].run.phase, RunPhase::Cancelled);

        assert!(!app.run_event(
            0,
            sample.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);

        let next_sample = app.queue_run(0).unwrap();
        assert_eq!(app.problems[0].stress.id, None);
        assert_eq!(app.problems[0].stress.phase, StressPhase::Cancelled);
        assert!(!app.stress_event(
            0,
            stress.run_id,
            StressEvent::Progress {
                case_number: 1,
                seed: 100,
                passed: 1,
                elapsed: Duration::from_millis(10),
                cases_per_second: 100.0,
            },
        ));
        assert_eq!(app.problems[0].detail_mode, DetailMode::Samples);
        assert_eq!(app.problems[0].run.id, Some(next_sample.run_id));
    }

    #[test]
    fn stress_failure_is_owned_and_shown_without_destroying_sample_state() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let sample = app.queue_run(0).unwrap();
        assert!(app.run_started(0, sample.run_id));
        assert!(app.run_event(
            0,
            sample.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            sample.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(3),
            },
        ));

        let stress = app.queue_stress(0, 100).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Started {
                base_seed: 100,
                case_limit: None,
            },
        ));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 14,
                base_seed: 100,
                seed: 113,
                input: "2\n1 2\n".to_string(),
                expected: "No\n".to_string(),
                actual: "Yes\n".to_string(),
                stderr: String::new(),
                candidate_elapsed: Duration::from_millis(4),
                elapsed: Duration::from_millis(80),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));

        assert_eq!(app.problems[0].run.cases[0].verdict, CaseVerdict::Accepted);
        assert_eq!(
            app.problems[0].run.cases[1].verdict,
            CaseVerdict::WrongAnswer
        );
        assert_eq!(app.problems[0].sample_cases, 1);
        assert_eq!(app.problems[0].total_cases, 2);
        assert_eq!(
            app.problems[0]
                .saved_stress_case
                .as_ref()
                .map(|case| (case.input.as_str(), case.expected.as_str())),
            Some(("2\n1 2\n", "No\n"))
        );
        assert_eq!(app.problems[0].stress.phase, StressPhase::Failed);
        let detail = detail_text(&app);
        assert!(detail.contains("STRESS WA   case 14   seed 113"));
        assert!(detail.contains("▼ Input\n2\n1 2\n"));
        assert!(detail.contains("▼ Expected\nNo\n"));
        assert!(detail.contains("▼ Actual\nYes\n"));
    }

    #[test]
    fn normal_test_layout_promotes_saved_stress_case_as_last_case() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseLayout {
                sample_cases: 1,
                stress_case: Some(Sample {
                    input: "9\n".to_string(),
                    output: "10\n".to_string(),
                }),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 2 },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(2),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 2,
                elapsed: Duration::from_millis(3),
            },
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseComparison {
                number: 2,
                input: "9\n".to_string(),
                expected: "10\n".to_string(),
                actual: "11\n".to_string(),
            },
        ));

        assert_eq!(app.problems[0].sample_cases, 1);
        assert_eq!(app.problems[0].total_cases, 2);
        assert!(app.next_case());
        let detail = detail_text(&app);
        assert!(detail.contains("stress 1 / 1   WA"));
        assert!(detail.contains("▼ Input\n9\n"));
        assert!(detail.contains("▼ Expected\n10\n"));
        assert!(detail.contains("▼ Actual\n11\n"));
    }

    #[test]
    fn case_navigation_switches_from_live_stress_to_the_only_saved_case() {
        let mut app = WatchApp::new_with_stress_cases(
            &contest(1),
            vec![0],
            vec![Some(Sample {
                input: "saved input\n".to_string(),
                output: "saved expected\n".to_string(),
            })],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let stress = app.queue_stress(0, 100).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);

        assert!(app.next_case());

        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.problems[0].detail_mode, DetailMode::Samples);
        let detail = detail_text(&app);
        assert!(detail.contains("stress 1 / 1   Pending"));
        assert!(detail.contains("▼ Input\nsaved input\n"));
        assert!(detail.contains("▼ Expected\nsaved expected\n"));
        assert!(!detail.contains("STRESS RUNNING"));
    }

    #[test]
    fn replacing_an_accepted_stress_case_updates_the_preserved_run_summary() {
        let mut app = WatchApp::new_with_stress_cases(
            &contest(1),
            vec![1],
            vec![Some(Sample {
                input: "old input\n".to_string(),
                output: "old expected\n".to_string(),
            })],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let normal = app.queue_run(0).unwrap();
        assert!(app.run_started(0, normal.run_id));
        assert!(app.run_event(
            0,
            normal.run_id,
            TestEvent::TestRunStarted { total_cases: 2 },
        ));
        for number in 1..=2 {
            assert!(app.run_event(
                0,
                normal.run_id,
                TestEvent::TestCaseAccepted {
                    number,
                    elapsed: Duration::from_millis(1),
                },
            ));
        }
        assert!(app.run_event(
            0,
            normal.run_id,
            TestEvent::TestRunFinished {
                accepted: 2,
                total_cases: 2,
            },
        ));

        let stress = app.queue_stress(0, 200).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Started {
                base_seed: 200,
                case_limit: None,
            },
        ));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 1,
                base_seed: 200,
                seed: 200,
                input: "new input\n".to_string(),
                expected: "new expected\n".to_string(),
                actual: "new actual\n".to_string(),
                stderr: String::new(),
                candidate_elapsed: Duration::from_millis(2),
                elapsed: Duration::from_millis(5),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));

        let problem = &app.problems[0];
        assert_eq!(problem.run.accepted, 1);
        assert_eq!(problem.run.total_cases, 2);
        assert_eq!(problem.run.cases[1].verdict, CaseVerdict::WrongAnswer);
    }

    #[test]
    fn live_stress_result_and_same_domain_rerun_each_reset_all_folds() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let stress = app.queue_stress(0, 200).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Started {
                base_seed: 200,
                case_limit: None,
            },
        ));
        collapse_all_folds(&mut app);

        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 1,
                base_seed: 200,
                seed: 201,
                input: "input\n".to_string(),
                expected: "expected\n".to_string(),
                actual: "actual\n".to_string(),
                stderr: "stderr\n".to_string(),
                candidate_elapsed: Duration::from_millis(2),
                elapsed: Duration::from_millis(5),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));
        assert_all_folds_expanded(&app);

        collapse_all_folds(&mut app);
        assert!(app.queue_stress(0, 300).is_some());
        assert_all_folds_expanded(&app);
    }

    #[test]
    fn replacing_selected_stress_case_invalidates_equal_shape_detail() {
        let mut app = WatchApp::new_with_stress_cases(
            &contest(1),
            vec![0],
            vec![Some(Sample {
                input: "old input\n".to_string(),
                output: "old expected\n".to_string(),
            })],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));

        let normal = app.queue_run(0).unwrap();
        assert!(app.run_started(0, normal.run_id));
        assert!(app.run_event(
            0,
            normal.run_id,
            TestEvent::TestRunStarted { total_cases: 1 },
        ));
        assert!(app.run_event(
            0,
            normal.run_id,
            TestEvent::TestCaseWrongAnswer {
                number: 1,
                elapsed: Duration::from_millis(2),
            },
        ));
        assert!(app.run_event(
            0,
            normal.run_id,
            TestEvent::TestCaseComparison {
                number: 1,
                input: "old input\n".to_string(),
                expected: "old expected\n".to_string(),
                actual: "old actual\n".to_string(),
            },
        ));
        assert!(app.run_event(
            0,
            normal.run_id,
            TestEvent::TestRunFinished {
                accepted: 0,
                total_cases: 1,
            },
        ));

        let stress = app.queue_stress(0, 200).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Started {
                base_seed: 200,
                case_limit: None,
            },
        ));
        assert!(app.next_case());
        assert_eq!(app.problems[0].detail_mode, DetailMode::Samples);

        let before_lengths = DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text().len())
            .collect::<Vec<_>>();
        let revision = app.detail_revision();

        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 1,
                base_seed: 200,
                seed: 200,
                input: "new input\n".to_string(),
                expected: "new expected\n".to_string(),
                actual: "new actual\n".to_string(),
                stderr: String::new(),
                candidate_elapsed: Duration::from_millis(2),
                elapsed: Duration::from_millis(5),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));

        let after_lengths = DetailDocument::from_app(&app)
            .segments()
            .map(|segment| segment.text().len())
            .collect::<Vec<_>>();
        assert_eq!(after_lengths, before_lengths);
        assert_ne!(app.detail_revision(), revision);
        let detail = detail_text(&app);
        assert!(detail.contains("▼ Input\nnew input\n"));
        assert!(detail.contains("▼ Expected\nnew expected\n"));
        assert!(detail.contains("▼ Actual\nnew actual\n"));
        assert!(!detail.contains("old input"));
    }

    #[test]
    fn promoted_only_case_replaces_obsolete_no_samples_detail() {
        let mut app = WatchApp::new(&contest(1), vec![0]).unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));

        let normal = app.queue_run(0).unwrap();
        assert!(app.run_started(0, normal.run_id));
        assert!(app.run_event(0, normal.run_id, TestEvent::NoSamples));
        assert_eq!(app.problems[0].run.phase, RunPhase::NoSamples);

        let stress = app.queue_stress(0, 300).unwrap();
        assert!(app.run_started(0, stress.run_id));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Started {
                base_seed: 300,
                case_limit: None,
            },
        ));
        assert!(app.stress_event(
            0,
            stress.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::RuntimeError,
                case_number: 1,
                base_seed: 300,
                seed: 300,
                input: "promoted input\n".to_string(),
                expected: "trusted expected\n".to_string(),
                actual: String::new(),
                stderr: "runtime error\n".to_string(),
                candidate_elapsed: Duration::from_millis(2),
                elapsed: Duration::from_millis(5),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));

        assert!(app.next_case());
        let detail = detail_text(&app);
        assert!(detail.contains("stress 1 / 1   RE"));
        assert!(detail.contains("▼ Input\npromoted input\n"));
        assert!(detail.contains("▼ Expected\ntrusted expected\n"));
        assert!(!detail.contains("No samples"));
    }

    #[test]
    fn test_layout_and_case_events_preserve_user_input_selection_and_detail_state() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![2],
            vec![Some(Sample {
                input: "old stress\n".to_string(),
                output: "old expected\n".to_string(),
            })],
            vec![loaded_user_inputs(&[(3, "user\r\ninput\r\n")])],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.next_case());
        assert!(app.next_case());
        assert!(app.next_case());
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(3))),
        );
        app.toggle_detail_section(DetailSectionKind::Input);
        assert!(app.scroll_detail_down(27));
        let revision = app.detail_revision();

        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseLayout {
                sample_cases: 1,
                stress_case: None,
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
                elapsed: Duration::from_millis(2),
            },
        ));

        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(3))),
        );
        assert_eq!(app.current_problem().unwrap().sample_cases, 1);
        assert!(app.current_problem().unwrap().saved_stress_case.is_none());
        assert_eq!(app.current_problem().unwrap().total_cases, 1);
        assert_eq!(app.current_problem().unwrap().run.cases.len(), 1);
        assert_eq!(app.detail_scroll(), 27);
        assert!(
            app.detail_fold_state()
                .is_collapsed(DetailSectionKind::Input)
        );
        assert_eq!(app.detail_revision(), revision);
    }

    #[test]
    fn run_lifecycle_preserves_user_input_selection_fold_scroll_and_revision() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![1],
            vec![None],
            vec![loaded_user_inputs(&[(3, "user input\r\n")])],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        assert!(app.next_case());

        let selection = Some(CaseSelection::UserInput(UserInputSelection::Persisted(3)));
        assert_case_selection(&app, selection);
        app.toggle_detail_section(DetailSectionKind::Input);
        assert!(app.scroll_detail_down(27));
        let folds = app.detail_fold_state();
        let scroll = app.detail_scroll();
        let revision = app.detail_revision();

        let assert_preserved = |app: &WatchApp, operation: &str| {
            assert_eq!(app.case_selection(), selection, "{operation}: selection");
            assert_eq!(app.detail_fold_state(), folds, "{operation}: folds");
            assert_eq!(app.detail_scroll(), scroll, "{operation}: scroll");
            assert_eq!(app.detail_revision(), revision, "{operation}: revision");
            assert_selection_invariant(app);
        };

        let first = app.queue_run(0).unwrap();
        assert_preserved(&app, "queue_run");

        assert!(app.run_started(0, first.run_id));
        assert_preserved(&app, "run_started");

        assert!(app.run_requeued(0, first.run_id));
        assert_preserved(&app, "run_requeued");

        assert!(app.run_started(0, first.run_id));
        assert_preserved(&app, "run_started after requeue");

        assert!(app.run_completed(0, first.run_id));
        assert_preserved(&app, "run_completed");

        let second = app.queue_run(0).unwrap();
        assert_preserved(&app, "queue_run before failure");
        assert!(app.run_started(0, second.run_id));
        assert_preserved(&app, "run_started before failure");
        assert!(app.run_failed(0, second.run_id, "runner failed".to_string()));
        assert_preserved(&app, "run_failed");
    }

    #[test]
    fn saved_stress_failure_does_not_replace_or_invalidate_user_input_detail() {
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![loaded_user_inputs(&[(8, "kept user input\r\n")])],
        )
        .unwrap();
        assert!(app.source_changed(0, PathBuf::from("A.py"), Language::Python));
        let request = app.queue_stress(0, 99).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.stress_event(
            0,
            request.run_id,
            StressEvent::Started {
                base_seed: 99,
                case_limit: None,
            },
        ));
        assert!(app.next_case(), "case navigation exits live Stress mode");
        assert_eq!(
            app.current_problem().unwrap().detail_mode,
            DetailMode::Samples
        );
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8))),
        );
        app.toggle_detail_section(DetailSectionKind::Input);
        assert!(app.scroll_detail_down(19));
        let revision = app.detail_revision();

        assert!(app.stress_event(
            0,
            request.run_id,
            StressEvent::Failed {
                kind: CandidateFailureKind::WrongAnswer,
                case_number: 4,
                base_seed: 99,
                seed: 102,
                input: "saved stress input\n".to_string(),
                expected: "expected\n".to_string(),
                actual: "actual\n".to_string(),
                stderr: String::new(),
                candidate_elapsed: Duration::from_millis(3),
                elapsed: Duration::from_millis(12),
                saved_to: PathBuf::from(".atc/stress/A"),
            },
        ));

        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Persisted(8))),
        );
        assert_eq!(app.current_problem().unwrap().total_cases, 1);
        assert_eq!(app.current_problem().unwrap().run.cases.len(), 1);
        assert_eq!(app.detail_scroll(), 19);
        assert!(
            app.detail_fold_state()
                .is_collapsed(DetailSectionKind::Input)
        );
        assert_eq!(app.detail_revision(), revision);
        assert!(detail_text(&app).contains("▶ Input"));
        assert!(!detail_text(&app).contains("saved stress input"));
    }

    #[test]
    fn persisted_and_draft_user_input_details_preserve_exact_content_and_fold_identity() {
        let persisted = "alpha\r\n\r\nomega\r\n";
        let mut ready = UserInputReadyState::new(vec![PersistedUserInputState {
            id: 3,
            content: persisted.to_string(),
        }]);
        ready.begin_draft().unwrap();
        let draft = "draft\r\n\r\nbody\n";
        ready.edit_mut().unwrap().replace_buffer(draft.to_string());
        let mut app = WatchApp::new_with_session_data(
            &contest(1),
            vec![0],
            vec![None],
            vec![UserInputState::Ready(ready)],
        )
        .unwrap();

        let persisted_document = DetailDocument::from_app(&app);
        assert_eq!(
            persisted_document.section_body(DetailSectionKind::Input),
            Some(persisted)
        );
        assert!(detail_text(&app).contains("▼ Input\nalpha\r\n\r\nomega\r\n"));

        app.toggle_detail_section(DetailSectionKind::Input);
        assert!(detail_text(&app).contains("▶ Input"));
        assert_eq!(
            DetailDocument::from_app(&app).section_body(DetailSectionKind::Input),
            Some(persisted)
        );

        assert!(app.next_case());
        assert_case_selection(
            &app,
            Some(CaseSelection::UserInput(UserInputSelection::Draft)),
        );
        assert!(
            !app.detail_fold_state()
                .is_collapsed(DetailSectionKind::Input),
            "changing semantic detail identity resets folds"
        );
        assert_eq!(
            DetailDocument::from_app(&app).section_body(DetailSectionKind::Input),
            Some(draft)
        );
    }

    #[test]
    fn selected_case_is_clamped_to_current_problem_sample_count_on_requeue() {
        let (mut app, run_id) = queued_cpp_app(3);
        assert!(app.run_started(0, run_id));
        assert!(app.run_event(0, run_id, TestEvent::TestRunStarted { total_cases: 3 },));
        app.case_selection = Some(CaseSelection::Test(2));
        app.problems[0].total_cases = 1;

        assert!(app.run_requeued(0, run_id));

        assert_eq!(app.selected_case(), 0);
        assert_eq!(app.problems[0].run.total_cases, 1);
        assert_eq!(app.problems[0].run.cases.len(), 1);
        assert_selection_invariant(&app);
    }

    // --- M2: concrete sources, selection, and result ownership ---

    use crate::tui::message::{Message, RunResults};

    fn source(labels: &[&str], file: &str) -> SourceState {
        SourceState::new(
            PathBuf::from(file),
            crate::source_name::SourceName::fixture(labels, file),
        )
        .unwrap()
    }

    fn store_app(contest: &Contest) -> (WatchApp, RunResults, RunGeneration) {
        use super::super::run_results::{RunResultRetention, RunResultStore};
        let generation = RunGeneration::new(&contest.contest_id);
        let mut app = WatchApp::new_with_run_generation(
            contest,
            generation.clone(),
            vec![1; contest.problems.len()],
            vec![None; contest.problems.len()],
            vec![loaded_user_inputs(&[]); contest.problems.len()],
        )
        .unwrap();
        let results =
            RunResultStore::default().register(generation.scope(), RunResultRetention::Contest);
        let (tx, _rx) = std::sync::mpsc::channel();
        std::mem::forget(_rx);
        app.attach_run_view(results.attach(tx).unwrap()).unwrap();
        (app, results, generation)
    }

    fn finish_with_wrong_answer(results: &RunResults, request: &RunRequest) {
        for message in [
            Message::RunStarted {
                run_id: request.run_id,
                target: request.target.clone(),
            },
            Message::RunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: TestEvent::TestRunStarted { total_cases: 1 },
            },
            Message::RunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: TestEvent::TestCaseWrongAnswer {
                    number: 1,
                    elapsed: Duration::from_millis(1),
                },
            },
            Message::RunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: TestEvent::TestRunFinished {
                    accepted: 0,
                    total_cases: 1,
                },
            },
            Message::RunCompleted {
                run_id: request.run_id,
                target: request.target.clone(),
            },
        ] {
            results.send(message).unwrap();
        }
    }

    #[test]
    fn each_save_makes_the_saved_file_the_run_target() {
        let labels = ["A"];
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        for file in ["A.cpp", "A.2.cpp", "A.retry.cpp", "A.2.py", "A.cpp"] {
            let saved = source(&labels, file);
            let before = app.problems[0].source_revision;
            assert!(app.source_saved(0, saved.clone()), "{file}");
            assert_eq!(app.problems[0].source.as_ref(), Some(&saved));
            assert!(app.problems[0].source_revision > before, "{file}");
            let request = app.queue_run(0).unwrap();
            assert_eq!(request.source.file_name(), file);
            assert_eq!(request.language(), saved.language());
            assert_eq!(app.problems[0].run.source.as_ref(), Some(saved.name()));
        }
    }

    #[test]
    fn debug_applies_to_cpp_alternates_and_not_to_python_ones() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        app.toggle_debug();
        for (file, debug) in [
            ("A.2.cpp", true),
            ("A.retry.py", false),
            ("A.retry.cpp", true),
        ] {
            assert!(app.source_saved(0, source(&["A"], file)));
            let request = app.queue_run(0).unwrap();
            assert_eq!(request.source.file_name(), file);
            assert_eq!(request.debug, debug, "{file}");
            assert_eq!(app.problems[0].run.debug, debug, "{file}");
        }
    }

    #[test]
    fn resaving_the_same_source_advances_the_revision_and_reruns_it() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        let saved = source(&["A"], "A.2.cpp");
        assert!(app.source_saved(0, saved.clone()));
        let first = app.queue_run(0).unwrap();
        let revision = app.problems[0].source_revision;
        assert!(app.source_saved(0, saved.clone()));
        assert!(app.problems[0].source_revision > revision);
        let second = app.queue_run(0).unwrap();
        assert_eq!(second.source, first.source);
        assert!(second.run_id > first.run_id);
    }

    #[test]
    fn a_source_is_accepted_only_for_its_own_problem() {
        let mut app = WatchApp::new(&contest(2), vec![1, 1]).unwrap();
        let other = source(&["A", "B"], "B.2.cpp");
        assert!(!app.source_saved(0, other.clone()));
        assert!(!app.source_opened(0, other));
        assert!(app.problems[0].source.is_none());
        assert!(app.queue_run(0).is_none());
        assert!(
            SourceState::new(
                PathBuf::from("A.cpp"),
                crate::source_name::SourceName::fixture(&["A"], "A.2.cpp")
            )
            .is_none()
        );
    }

    #[test]
    fn opening_another_source_selects_it_without_a_run_or_a_save() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.source_saved(0, source(&["A"], "A.cpp")));
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 1 }
        ));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseAccepted {
                number: 1,
                elapsed: Duration::from_millis(1),
            }
        ));
        assert!(app.run_completed(0, request.run_id));
        assert_eq!(app.problems[0].run.phase, RunPhase::Finished);

        let opened = source(&["A"], "A.2.cpp");
        assert!(app.source_opened(0, opened.clone()));
        assert_eq!(app.problems[0].source.as_ref(), Some(&opened));
        // The AC of A.cpp is not shown as the result of A.2.cpp, and nothing was queued.
        assert_eq!(app.problems[0].run.phase, RunPhase::Idle);
        assert_eq!(app.problems[0].run.id, None);
        assert_eq!(app.problems[0].run.cases[0].verdict, CaseVerdict::Pending);
        assert!(app.take_user_input_run_request().is_none());
        // Opening the selected source again changes nothing.
        let revision = app.problems[0].source_revision;
        assert!(app.source_opened(0, opened));
        assert_eq!(app.problems[0].source_revision, revision);
    }

    #[test]
    fn removing_an_unselected_source_keeps_the_selection_and_its_runs() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        let selected = source(&["A"], "A.2.cpp");
        assert!(app.source_saved(0, selected.clone()));
        let request = app.queue_run(0).unwrap();
        let gate = app.problems[0].user_input_start_gate.clone();
        let revision = app.problems[0].source_revision;
        for other in ["A.cpp", "A.retry.cpp", "A.2.py"] {
            let other = source(&["A"], other);
            let removal = app.source_removed(0, other.path(), other.name()).unwrap();
            assert_eq!(removal.retired_before, None);
            assert!(!removal.changed);
        }
        assert_eq!(app.problems[0].source.as_ref(), Some(&selected));
        assert!(!gate.is_retired(revision));
        assert_eq!(app.problems[0].run.id, Some(request.run_id));
        // The selection is a file: the same name in another directory is another file.
        let removal = app
            .source_removed(0, Path::new("elsewhere/A.2.cpp"), selected.name())
            .unwrap();
        assert_eq!(removal.retired_before, None);
        assert_eq!(app.problems[0].source.as_ref(), Some(&selected));
        assert!(!gate.is_retired(revision));
        // A source of another problem is not this problem's.
        let other_problem = SourceState::new(
            PathBuf::from("B.cpp"),
            crate::source_name::SourceName::fixture(&["A", "B"], "B.cpp"),
        )
        .unwrap();
        assert!(
            app.source_removed(0, other_problem.path(), other_problem.name())
                .is_none()
        );
    }

    #[test]
    fn removing_the_selected_source_clears_it_without_falling_back() {
        let mut app = WatchApp::new(&contest(1), vec![1]).unwrap();
        assert!(app.source_saved(0, source(&["A"], "A.cpp")));
        let selected = source(&["A"], "A.2.cpp");
        assert!(app.source_saved(0, selected.clone()));
        let request = app.queue_run(0).unwrap();
        let gate = app.problems[0].user_input_start_gate.clone();
        let revision = app.problems[0].source_revision;
        let removal = app
            .source_removed(0, selected.path(), selected.name())
            .unwrap();
        assert_eq!(removal.target, request.target);
        assert!(gate.is_retired(revision));
        assert!(removal.retired_before.unwrap() > revision);
        assert!(removal.changed);
        assert!(app.problems[0].source.is_none());
        assert_eq!(app.problems[0].run.phase, RunPhase::Idle);
        // A.cpp still exists, but nothing runs until a source is saved or opened again.
        assert!(app.queue_run(0).is_none());
        assert!(app.queue_stress(0, 1).is_none());
        assert!(!app.run_completed(0, request.run_id));
    }

    #[test]
    fn stress_and_user_input_requests_name_the_selected_source() {
        let mut app = WatchApp::new_with_run_generation(
            &contest(1),
            RunGeneration::new("abc123"),
            vec![1],
            vec![None],
            vec![loaded_user_inputs(&[(1, "stdin")])],
        )
        .unwrap();
        let selected = source(&["A"], "A.retry.py");
        assert!(app.source_saved(0, selected.clone()));
        let stress = app.queue_stress(0, 7).unwrap();
        assert_eq!(&stress.source, selected.name());
        assert_eq!(
            app.problems[0].stress.source.as_ref(),
            Some(selected.name())
        );

        app.case_selection = Some(CaseSelection::UserInput(UserInputSelection::Persisted(1)));
        assert!(app.enqueue_selected_user_input());
        let user_input = app.take_user_input_run_request().unwrap();
        assert_eq!(&user_input.source, selected.name());
        let ready = app.problems[0].user_inputs.ready().unwrap();
        let run = ready.last_run(UserInputSelection::Persisted(1)).unwrap();
        assert_eq!(run.source.as_ref(), Some(selected.name()));
    }

    #[test]
    fn a_late_result_of_the_previous_source_is_never_shown_for_the_saved_one() {
        let contest = contest(1);
        let (mut app, results, _) = store_app(&contest);
        assert!(app.source_saved(0, source(&["A"], "A.cpp")));
        let first = app.queue_run(0).unwrap();
        results.admitted(&first, 1);
        assert!(app.source_saved(0, source(&["A"], "A.2.cpp")));
        let second = app.queue_run(0).unwrap();
        results.admitted(&second, 1);
        // The attempt of A.cpp reports late, both directly and through the store.
        finish_with_wrong_answer(&results, &first);
        assert!(!app.run_completed(0, first.run_id));
        app.apply_execution_updates();
        let run = &app.problems[0].run;
        assert_eq!(run.id, Some(second.run_id));
        assert_eq!(
            run.source.as_ref().map(|name| name.file_name()),
            Some("A.2.cpp")
        );
        assert_eq!(run.phase, RunPhase::Queued);
        assert_eq!(run.cases[0].verdict, CaseVerdict::Pending);
    }

    #[test]
    fn stored_results_of_another_source_are_hidden_and_an_active_run_stays_visible() {
        let contest = contest(1);
        let (mut app, results, generation) = store_app(&contest);
        assert!(app.source_saved(0, source(&["A"], "A.cpp")));
        let first = app.queue_run(0).unwrap();
        results.admitted(&first, 1);
        results
            .send(Message::RunStarted {
                run_id: first.run_id,
                target: first.target.clone(),
            })
            .unwrap();
        app.apply_execution_updates();

        // Opened while A.cpp still runs: the attempt stays visible so it can be followed.
        assert!(app.source_opened(0, source(&["A"], "A.2.cpp")));
        assert_eq!(app.problems[0].run.id, Some(first.run_id));
        assert!(matches!(
            app.problems[0].run.phase,
            RunPhase::Compiling | RunPhase::Running
        ));

        // Its verdict is not shown for A.2.cpp once it ends.
        finish_with_wrong_answer(&results, &first);
        app.apply_execution_updates();
        assert_eq!(app.problems[0].run.phase, RunPhase::Idle);
        assert_eq!(app.problems[0].run.cases[0].verdict, CaseVerdict::Pending);

        // A view rebuilt with A.2.cpp selected never shows the stored A.cpp verdict.
        drop(app);
        let generation_app = |selected: Option<SourceState>| {
            let mut app = WatchApp::new_with_run_generation(
                &contest,
                generation.clone(),
                vec![1],
                vec![None],
                vec![loaded_user_inputs(&[])],
            )
            .unwrap();
            if let Some(selected) = selected {
                assert!(app.source_opened(0, selected));
            }
            let (tx, rx) = std::sync::mpsc::channel();
            std::mem::forget(rx);
            app.attach_run_view(results.attach(tx).unwrap()).unwrap();
            app
        };
        let rebuilt = generation_app(Some(source(&["A"], "A.2.cpp")));
        assert_eq!(rebuilt.problems[0].run.phase, RunPhase::Idle);
        drop(rebuilt);
        // Without a selected source the latest result is restored as before.
        let restored = generation_app(None);
        assert_eq!(restored.problems[0].run.phase, RunPhase::Finished);
        assert_eq!(
            restored.problems[0].run.cases[0].verdict,
            CaseVerdict::WrongAnswer
        );
        drop(restored);
        // With the source of the result selected, it is shown.
        let same = generation_app(Some(source(&["A"], "A.cpp")));
        assert_eq!(same.problems[0].run.phase, RunPhase::Finished);
    }

    // --- M2 review: Stress rows, removal of sources, attribution ---

    fn start_stress(results: &RunResults, request: &RunRequest) {
        results.admitted(request, 1);
        for message in [
            Message::RunStarted {
                run_id: request.run_id,
                target: request.target.clone(),
            },
            Message::StressEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: StressEvent::Started {
                    base_seed: 1,
                    case_limit: None,
                },
            },
        ] {
            results.send(message).unwrap();
        }
    }

    fn stress_progress(results: &RunResults, request: &RunRequest, passed: u64) {
        results
            .send(Message::StressEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: StressEvent::Progress {
                    case_number: passed + 1,
                    seed: passed + 1,
                    passed,
                    elapsed: Duration::from_millis(1),
                    cases_per_second: 1.0,
                },
            })
            .unwrap();
    }

    fn fail_stress(results: &RunResults, request: &RunRequest, actual: &str) {
        results
            .send(Message::StressEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: StressEvent::Failed {
                    kind: CandidateFailureKind::WrongAnswer,
                    case_number: 3,
                    base_seed: 1,
                    seed: 3,
                    input: "counterexample\n".into(),
                    expected: "expected\n".into(),
                    actual: actual.into(),
                    stderr: format!("stderr of {actual}"),
                    candidate_elapsed: Duration::from_millis(2),
                    elapsed: Duration::from_millis(3),
                    saved_to: PathBuf::from(".atc/stress/A"),
                },
            })
            .unwrap();
    }

    fn finish_samples_with_accepted(results: &RunResults, request: &RunRequest) {
        results.admitted(request, 1);
        for message in [
            Message::RunStarted {
                run_id: request.run_id,
                target: request.target.clone(),
            },
            Message::RunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: TestEvent::TestRunStarted { total_cases: 1 },
            },
            Message::RunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: TestEvent::TestCaseAccepted {
                    number: 1,
                    elapsed: Duration::from_millis(1),
                },
            },
            Message::RunEvent {
                run_id: request.run_id,
                target: request.target.clone(),
                event: TestEvent::TestRunFinished {
                    accepted: 1,
                    total_cases: 1,
                },
            },
            Message::RunCompleted {
                run_id: request.run_id,
                target: request.target.clone(),
            },
        ] {
            results.send(message).unwrap();
        }
    }

    /// A new view of the same generation, with `selected` selected before the store is
    /// projected (as when a view is rebuilt).
    fn rebuilt_view(
        contest: &Contest,
        generation: &RunGeneration,
        results: &RunResults,
        selected: Option<SourceState>,
    ) -> WatchApp {
        let mut app = WatchApp::new_with_run_generation(
            contest,
            generation.clone(),
            vec![1; contest.problems.len()],
            vec![None; contest.problems.len()],
            vec![loaded_user_inputs(&[]); contest.problems.len()],
        )
        .unwrap();
        if let Some(selected) = selected {
            assert!(app.source_opened(0, selected));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::mem::forget(rx);
        app.attach_run_view(results.attach(tx).unwrap()).unwrap();
        app
    }

    fn assert_stress_row_hidden(app: &WatchApp) {
        let problem = &app.problems[0];
        // The saved case is problem-wide: its input and expected output stay.
        let saved = problem.saved_stress_case.as_ref().unwrap();
        assert_eq!(saved.input.as_str(), "counterexample\n");
        assert_eq!(saved.expected.as_str(), "expected\n");
        assert_eq!(problem.total_cases, 2);
        let row = &problem.run.cases[1];
        assert_eq!(row.verdict, CaseVerdict::Pending);
        assert_eq!(row.actual, None);
        assert_eq!(row.stderr, None);
        assert_eq!(row.elapsed, None);
        assert!(problem.stress.failure.is_none());
    }

    #[test]
    fn a_stress_failure_of_another_source_never_fills_the_selected_sources_rows() {
        // Another language, and another source of the same language.
        for (stressed, opened) in [("A.cpp", "A.py"), ("A.cpp", "A.2.cpp")] {
            let contest = contest(1);
            let (mut app, results, generation) = store_app(&contest);
            assert!(app.source_opened(0, source(&["A"], stressed)));
            // No sample run exists: RunState::source is None.
            let stress = app.queue_stress(0, 1).unwrap();
            start_stress(&results, &stress);
            app.apply_execution_updates();
            assert!(app.source_opened(0, source(&["A"], opened)));
            fail_stress(&results, &stress, "stressed output\n");
            app.apply_execution_updates();
            assert_eq!(app.problems[0].run.source, None);
            assert_stress_row_hidden(&app);
            assert_eq!(app.problems[0].stress.phase, StressPhase::Idle);
            drop(app);

            // Rebuilt from the store with the other source selected: still hidden.
            let other = rebuilt_view(
                &contest,
                &generation,
                &results,
                Some(source(&["A"], opened)),
            );
            assert_stress_row_hidden(&other);
            drop(other);

            // With the stressed source selected, the failure shows as before.
            let own = rebuilt_view(
                &contest,
                &generation,
                &results,
                Some(source(&["A"], stressed)),
            );
            let row = &own.problems[0].run.cases[1];
            assert_eq!(row.verdict, CaseVerdict::WrongAnswer, "{stressed}");
            assert_eq!(
                row.actual.as_deref().map(String::as_str),
                Some("stressed output\n")
            );
            assert_eq!(own.problems[0].stress.phase, StressPhase::Failed);
            drop(own);

            // Restored with nothing selected, the row keeps its attribution.
            let restored = rebuilt_view(&contest, &generation, &results, None);
            let row = &restored.problems[0].run.cases[1];
            assert_eq!(row.verdict, CaseVerdict::WrongAnswer);
            assert_eq!(
                row.source.as_ref().map(SourceName::file_name),
                Some(stressed)
            );
        }
    }

    #[test]
    fn a_stress_failure_of_another_source_keeps_the_selected_sources_sample_rows() {
        let contest = contest(1);
        let (mut app, results, generation) = store_app(&contest);
        let python = source(&["A"], "A.py");
        let cpp = source(&["A"], "A.cpp");
        assert!(app.source_saved(0, python.clone()));
        let samples = app.queue_run(0).unwrap();
        finish_samples_with_accepted(&results, &samples);
        app.apply_execution_updates();
        assert!(app.source_opened(0, cpp.clone()));
        let stress = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &stress);
        assert!(app.source_opened(0, python.clone()));
        fail_stress(&results, &stress, "cpp output\n");
        app.apply_execution_updates();
        // A.py's own sample result stays; the new row of A.cpp's failure is not A.py's.
        let run = &app.problems[0].run;
        assert_eq!(run.source.as_ref(), Some(python.name()));
        assert_eq!(run.cases[0].verdict, CaseVerdict::Accepted);
        assert_eq!(run.accepted, 1);
        assert_stress_row_hidden(&app);
        drop(app);

        // A.cpp selected: A.py's sample result is hidden, A.cpp's own row is kept.
        let own = rebuilt_view(&contest, &generation, &results, Some(cpp));
        let run = &own.problems[0].run;
        assert_eq!(run.cases[0].verdict, CaseVerdict::Pending);
        assert_eq!(run.cases[1].verdict, CaseVerdict::WrongAnswer);
        assert_eq!(
            run.cases[1].actual.as_deref().map(String::as_str),
            Some("cpp output\n")
        );
    }

    #[test]
    fn a_stress_failure_of_the_selected_source_is_shown_in_its_row() {
        let contest = contest(1);
        let (mut app, results, _) = store_app(&contest);
        assert!(app.source_opened(0, source(&["A"], "A.2.py")));
        let stress = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &stress);
        fail_stress(&results, &stress, "own output\n");
        app.apply_execution_updates();
        let problem = &app.problems[0];
        assert_eq!(problem.stress.phase, StressPhase::Failed);
        let row = &problem.run.cases[1];
        assert_eq!(row.verdict, CaseVerdict::WrongAnswer);
        assert_eq!(
            row.actual.as_deref().map(String::as_str),
            Some("own output\n")
        );
        assert_eq!(
            row.stderr.as_deref().map(String::as_str),
            Some("stderr of own output\n")
        );
    }

    #[test]
    fn a_late_stress_failure_of_a_superseded_attempt_changes_nothing() {
        let contest = contest(1);
        let (mut app, results, _) = store_app(&contest);
        assert!(app.source_opened(0, source(&["A"], "A.cpp")));
        let old = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &old);
        assert!(app.source_opened(0, source(&["A"], "A.2.cpp")));
        let new = app.queue_stress(0, 2).unwrap();
        start_stress(&results, &new);
        fail_stress(&results, &old, "late output\n");
        assert!(!app.stress_event(
            0,
            old.run_id,
            StressEvent::Cancelled {
                cases: 0,
                elapsed: Duration::ZERO,
            }
        ));
        app.apply_execution_updates();
        let problem = &app.problems[0];
        assert!(problem.saved_stress_case.is_none());
        assert_eq!(problem.total_cases, 1);
        assert_eq!(problem.stress.id, Some(new.run_id));
        assert_eq!(problem.stress.phase, StressPhase::Running);
        assert!(problem.stress.failure.is_none());
    }

    /// A.py runs a Stress attempt while A.cpp is selected (opened after the start).
    fn stress_of_python_while_cpp_is_selected() -> (WatchApp, RunResults, RunGeneration, RunRequest)
    {
        let contest = contest(1);
        let (mut app, results, generation) = store_app(&contest);
        assert!(app.source_opened(0, source(&["A"], "A.py")));
        let stress = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &stress);
        app.apply_execution_updates();
        assert!(app.source_opened(0, source(&["A"], "A.cpp")));
        assert_eq!(app.problems[0].stress.phase, StressPhase::Running);
        (app, results, generation, stress)
    }

    #[test]
    fn removing_only_the_selected_source_keeps_another_sources_stress_running() {
        let (mut app, results, _, stress) = stress_of_python_while_cpp_is_selected();
        let cpp = source(&["A"], "A.cpp");
        let removal = app.source_removed(0, cpp.path(), cpp.name()).unwrap();
        assert!(removal.retired_before.is_some());
        assert!(app.problems[0].source.is_none());
        // A.py's attempt continues and keeps reporting, in this view and in the store.
        stress_progress(&results, &stress, 5);
        app.apply_execution_updates();
        let problem = &app.problems[0];
        assert_eq!(problem.stress.id, Some(stress.run_id));
        assert_eq!(problem.stress.phase, StressPhase::Running);
        assert_eq!(problem.stress.passed, 5);
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
    }

    #[test]
    fn removing_the_running_source_cancels_it_and_keeps_the_selection() {
        let (mut app, results, generation, stress) = stress_of_python_while_cpp_is_selected();
        let python = source(&["A"], "A.py");
        let removal = app.source_removed(0, python.path(), python.name()).unwrap();
        assert_eq!(removal.retired_before, None);
        assert!(removal.changed);
        assert_eq!(
            app.problems[0]
                .source
                .as_ref()
                .map(|source| source.name().file_name()),
            Some("A.cpp")
        );
        assert_eq!(app.active_stress_identity(), None);
        // A late failure of the cancelled attempt is not applied anywhere.
        fail_stress(&results, &stress, "late output\n");
        app.apply_execution_updates();
        assert!(app.problems[0].stress.failure.is_none());
        assert!(app.problems[0].saved_stress_case.is_none());
        drop(app);
        let restored = rebuilt_view(&contest(1), &generation, &results, None);
        assert!(restored.problems[0].stress.failure.is_none());
        assert_ne!(restored.problems[0].stress.phase, StressPhase::Running);
    }

    #[test]
    fn removing_a_source_that_is_selected_and_running_clears_both() {
        let contest = contest(1);
        let (mut app, results, _) = store_app(&contest);
        let cpp = source(&["A"], "A.cpp");
        assert!(app.source_opened(0, cpp.clone()));
        let stress = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &stress);
        app.apply_execution_updates();
        let removal = app.source_removed(0, cpp.path(), cpp.name()).unwrap();
        assert!(removal.retired_before.is_some());
        assert!(app.problems[0].source.is_none());
        assert_eq!(app.active_stress_identity(), None);
    }

    #[test]
    fn removing_an_unrelated_source_changes_neither_selection_nor_attempt() {
        let (mut app, results, _, stress) = stress_of_python_while_cpp_is_selected();
        let retry = source(&["A"], "A.retry.cpp");
        let removal = app.source_removed(0, retry.path(), retry.name()).unwrap();
        assert_eq!(removal.retired_before, None);
        assert!(!removal.changed);
        stress_progress(&results, &stress, 2);
        app.apply_execution_updates();
        assert_eq!(
            app.problems[0]
                .source
                .as_ref()
                .map(|source| source.name().file_name()),
            Some("A.cpp")
        );
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
        assert_eq!(app.problems[0].stress.passed, 2);
    }

    #[test]
    fn removing_the_source_of_an_ended_stress_drops_it_from_the_store() {
        let (mut app, results, generation, stress) = stress_of_python_while_cpp_is_selected();
        fail_stress(&results, &stress, "python output\n");
        app.apply_execution_updates();
        // Hidden while A.cpp is selected, but kept in the store.
        assert!(app.problems[0].stress.failure.is_none());
        let python = source(&["A"], "A.py");
        let removal = app.source_removed(0, python.path(), python.name()).unwrap();
        assert_eq!(removal.retired_before, None);
        assert!(stress.source_lifetime.is_retired());
        drop(app);
        // No later projection brings the removed source's result back; the saved case's
        // input and expected output (problem-wide) remain.
        let restored = rebuilt_view(&contest(1), &generation, &results, None);
        let problem = &restored.problems[0];
        assert!(problem.stress.failure.is_none());
        assert_eq!(problem.stress.phase, StressPhase::Idle);
        assert_eq!(problem.run.cases[1].verdict, CaseVerdict::Pending);
        assert_eq!(
            problem.saved_stress_case.as_ref().unwrap().input.as_str(),
            "counterexample\n"
        );
    }

    #[test]
    fn stop_stress_still_reaches_an_attempt_of_another_source() {
        let (mut app, _results, _, stress) = stress_of_python_while_cpp_is_selected();
        assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
        assert!(app.cancel_stress(0, stress.run_id));
        assert_eq!(app.problems[0].stress.phase, StressPhase::Cancelled);
    }

    #[test]
    fn removed_unselected_sample_cannot_return_through_late_admission() {
        let contest = contest(1);
        let (mut app, results, generation) = store_app(&contest);
        let removed = source(&["A"], "A.py");
        assert!(app.source_opened(0, removed.clone()));
        let old = app.queue_run(0).unwrap();
        assert!(app.source_opened(0, source(&["A"], "A.cpp")));
        let removal = app
            .source_removed(0, removed.path(), removed.name())
            .unwrap();
        assert_eq!(removal.retired_before, None);
        assert_eq!(
            app.problems[0].source.as_ref().unwrap().name().file_name(),
            "A.cpp"
        );
        app.apply_execution_updates();

        // The worker had not seen the request at removal time. Reopen a same-name file
        // before sending a deliberately delayed admission and its completion.
        assert!(app.source_opened(0, removed.clone()));
        results.admitted(&old, 1);
        finish_with_wrong_answer(&results, &old);
        assert!(!app.apply_execution_updates());
        assert_eq!(app.problems[0].run.phase, RunPhase::Idle);
        drop(app);

        let mut rebuilt = rebuilt_view(&contest, &generation, &results, Some(removed));
        assert_eq!(rebuilt.problems[0].run.phase, RunPhase::Idle);
        let new = rebuilt.queue_run(0).unwrap();
        assert!(new.run_id > old.run_id);
        finish_samples_with_accepted(&results, &new);
        results.admitted(&old, 1);
        finish_with_wrong_answer(&results, &old);
        assert!(rebuilt.apply_execution_updates());
        assert_eq!(rebuilt.problems[0].run.id, Some(new.run_id));
        assert_eq!(
            rebuilt.problems[0].run.cases[0].verdict,
            CaseVerdict::Accepted
        );
    }

    #[test]
    fn retiring_a_staged_sample_restores_the_authoritative_result_in_both_watch_modes() {
        for workspace in [false, true] {
            let contest = contest(1);
            let (mut app, results, generation) = store_app(&contest);
            let kept = source(&["A"], "A.cpp");
            let removed = source(&["A"], "A.py");
            assert!(app.source_opened(0, kept));
            let running = app.queue_run(0).unwrap();
            results.admitted(&running, 1);
            results
                .send(Message::RunStarted {
                    target: running.target.clone(),
                    run_id: running.run_id,
                })
                .unwrap();
            assert!(app.apply_execution_updates());

            assert!(app.source_opened(0, removed.clone()));
            let staged = app.queue_run(0).unwrap();
            assert_eq!(app.problems[0].run.id, Some(staged.run_id));
            // Consume B's completion update while A is provisionally displayed.
            finish_samples_with_accepted(&results, &running);
            assert!(!app.apply_execution_updates());
            if workspace {
                let revision = generation
                    .source_gate(&staged.target.task_id)
                    .remove_source(removed.name())
                    .unwrap();
                results.source_removed(&generation, &staged.target, removed.name());
                // Cross-Contest publishes the execution update before selection removal.
                app.apply_execution_updates();
                assert!(app.workspace_source_removed(
                    staged.target.clone(),
                    revision,
                    removed.name().clone()
                ));
            } else {
                assert!(
                    app.source_removed(0, removed.path(), removed.name())
                        .unwrap()
                        .changed
                );
                app.apply_execution_updates();
            }
            assert!(app.problems[0].source.is_none());
            assert_eq!(app.problems[0].run.id, Some(running.run_id));
            assert_eq!(app.problems[0].run.cases[0].verdict, CaseVerdict::Accepted);
            results.admitted(&staged, 1);
            finish_with_wrong_answer(&results, &staged);
            assert!(!app.apply_execution_updates());
            let restored_run = app.problems[0].run.clone();

            drop(app);
            let mut rebuilt = rebuilt_view(&contest, &generation, &results, None);
            assert_eq!(rebuilt.problems[0].run, restored_run);
            assert!(rebuilt.source_opened(0, removed));
            let fresh = rebuilt.queue_run(0).unwrap();
            finish_samples_with_accepted(&results, &fresh);
            assert!(rebuilt.apply_execution_updates());
            finish_with_wrong_answer(&results, &running);
            assert!(!rebuilt.apply_execution_updates());
            assert_eq!(rebuilt.problems[0].run.id, Some(fresh.run_id));
        }
    }

    #[test]
    fn following_another_sources_stress_returns_to_samples_when_it_ends() {
        for ending in ["finished", "wrong answer", "error", "stop", "removed"] {
            let (mut app, results, _, stress) = stress_of_python_while_cpp_is_selected();
            assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);
            assert_eq!(app.active_stress_identity(), Some((0, stress.run_id)));
            assert!(detail_text(&app).contains("source     A.py"));
            assert!(app.set_detail_scroll_from_user(20));

            match ending {
                "finished" => results
                    .send(Message::RunCompleted {
                        target: stress.target.clone(),
                        run_id: stress.run_id,
                    })
                    .unwrap(),
                "wrong answer" => fail_stress(&results, &stress, "actual of A.py"),
                "error" => results
                    .send(Message::RunFailed {
                        target: stress.target.clone(),
                        run_id: stress.run_id,
                        error: "failed".into(),
                    })
                    .unwrap(),
                "stop" => {
                    assert!(app.cancel_stress(0, stress.run_id));
                    results.cancelled(&stress);
                }
                "removed" => {
                    let python = source(&["A"], "A.py");
                    assert!(
                        app.source_removed(0, python.path(), python.name())
                            .unwrap()
                            .changed
                    );
                }
                _ => unreachable!(),
            }
            app.apply_execution_updates();
            assert_eq!(app.problems[0].detail_mode, DetailMode::Samples, "{ending}");
            assert!(app.active_stress_identity().is_none());
            assert_eq!(app.selected_test_case(), Some(0));
            assert_eq!(app.detail_scroll(), 0);
            let detail = detail_text(&app);
            assert!(
                detail.contains("Waiting for a source change..."),
                "{ending}: {detail}"
            );
            assert!(!detail.contains("Stress has not been started."));
            if ending == "wrong answer" {
                assert!(app.next_case());
                assert_eq!(app.selected_test_case(), Some(1));
                assert!(detail_text(&app).contains("counterexample"));
            }
        }
    }

    #[test]
    fn explicit_stress_mode_keeps_its_own_finished_result() {
        let (mut app, results, _) = store_app(&contest(1));
        assert!(app.source_opened(0, source(&["A"], "A.py")));
        let stress = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &stress);
        fail_stress(&results, &stress, "my failure");
        assert!(app.apply_execution_updates());
        assert_eq!(app.problems[0].detail_mode, DetailMode::Stress);
        assert!(detail_text(&app).contains("my failure"));
    }

    #[test]
    fn saved_counterexample_detail_labels_only_the_source_that_ran_the_row() {
        let contest = contest(1);
        let (mut app, results, generation) = store_app(&contest);
        let primary = source(&["A"], "A.py");
        let alternate = source(&["A"], "A.3.py");
        assert!(app.source_opened(0, primary.clone()));
        let sample = app.queue_run(0).unwrap();
        finish_samples_with_accepted(&results, &sample);
        assert!(app.apply_execution_updates());
        assert!(app.source_opened(0, alternate.clone()));
        let stress = app.queue_stress(0, 1).unwrap();
        start_stress(&results, &stress);
        fail_stress(&results, &stress, "actual of A.3.py");
        drop(app);

        for (selected, shown) in [
            (None, true),
            (Some(alternate), true),
            (Some(primary), false),
        ] {
            let mut restored = rebuilt_view(&contest, &generation, &results, selected);
            assert!(restored.next_case());
            let detail = detail_text(&restored);
            assert_eq!(detail.contains("source     A.3.py"), shown, "{detail}");
            assert_eq!(detail.contains("actual of A.3.py"), shown, "{detail}");
            assert_eq!(
                detail.contains("stderr of actual of A.3.py"),
                shown,
                "{detail}"
            );
            assert!(detail.contains("counterexample") && detail.contains("expected"));
            assert!(!detail.contains("source     A.py"));
            if shown {
                let mut terminal =
                    ratatui::Terminal::new(ratatui::backend::TestBackend::new(38, 28)).unwrap();
                let mut layout = super::super::detail_layout::DetailLayout::default();
                terminal
                    .draw(|frame| {
                        super::super::view::render(frame, &restored, &mut layout);
                    })
                    .unwrap();
                let rendered: String = terminal
                    .backend()
                    .buffer()
                    .content()
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect();
                assert!(rendered.contains("source     A.3.py"), "{rendered}");
            }
        }
    }

    #[test]
    fn sample_rerun_labels_the_saved_counterexample_only_after_a_result() {
        let mut app = WatchApp::new_with_stress_cases(
            &contest(1),
            vec![1],
            vec![Some(Sample {
                input: "1".into(),
                output: "2".into(),
            })],
        )
        .unwrap();
        assert!(app.source_opened(0, source(&["A"], "A.3.py")));
        let request = app.queue_run(0).unwrap();
        assert!(app.run_started(0, request.run_id));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestRunStarted { total_cases: 2 }
        ));
        assert!(app.next_case());
        let detail = detail_text(&app);
        assert!(detail.contains("Pending") && !detail.contains("source     "));
        assert!(app.run_event(
            0,
            request.run_id,
            TestEvent::TestCaseAccepted {
                number: 2,
                elapsed: Duration::from_millis(1),
            }
        ));
        let detail = detail_text(&app);
        assert!(detail.contains("source     A.3.py"), "{detail}");
        assert!(detail.contains("AC"), "{detail}");
    }

    #[test]
    fn m2_deleted_provisional_input_is_cleared_in_both_modes() {
        for cross in [false, true] {
            for input_first in [false, true] {
                let contest = contest(2);
                let (mut app, results, generation) = store_app(&contest);
                app.problems[0].user_inputs = loaded_user_inputs(&[(1, "one")]);
                app.problems[1].user_inputs = loaded_user_inputs(&[(2, "two")]);
                assert!(app.source_opened(1, source(&["A", "B"], "B.py")));
                assert!(app.enqueue_user_input_snapshot(
                    1,
                    UserInputRunTarget::Persisted(2),
                    "two"
                ));
                let unrelated = app.take_user_input_run_request().unwrap();
                assert!(app.source_opened(0, source(&["A"], "A.cpp")));
                let kept = app.queue_run(0).unwrap();
                finish_samples_with_accepted(&results, &kept);
                assert!(app.apply_execution_updates());
                let removed = source(&["A"], "A.py");
                assert!(app.source_opened(0, removed.clone()));
                let input = UserInputRunTarget::Persisted(1);
                let sample_first = (!input_first).then(|| app.queue_run(0).unwrap());
                assert!(app.enqueue_user_input_snapshot(0, input, "one"));
                let issued = app.take_user_input_run_request().unwrap();
                let staged = sample_first.unwrap_or_else(|| app.queue_run(0).unwrap());
                assert_eq!(staged.run_id > issued.run_id, input_first);
                assert!(app.problems[0].run.id != Some(kept.run_id)); // R1 hides the other source.
                if cross {
                    let revision = generation
                        .source_gate(&issued.target.task_id)
                        .remove_source(removed.name())
                        .unwrap();
                    results.source_removed(&generation, &issued.target, removed.name());
                    app.apply_execution_updates();
                    assert!(app.workspace_source_removed(
                        issued.target.clone(),
                        revision,
                        removed.name().clone()
                    ));
                } else {
                    assert!(
                        app.source_removed(0, removed.path(), removed.name())
                            .unwrap()
                            .changed
                    );
                    app.apply_execution_updates();
                }
                assert!(issued.source_lifetime.is_retired() && staged.source_lifetime.is_retired());
                assert_eq!(app.problems[0].run.id, Some(kept.run_id));
                let retained = app.problems[0]
                    .user_inputs
                    .ready()
                    .unwrap()
                    .last_run(UserInputSelection::Persisted(1));
                assert!(
                    retained.is_none(),
                    "cross={cross}, visible status={:?}",
                    retained.map(|run| run.status)
                );
                assert_eq!(
                    app.problems[0].user_inputs.ready().unwrap().persisted()[0].content,
                    "one"
                );
                assert_eq!(
                    app.problems[1]
                        .user_inputs
                        .ready()
                        .unwrap()
                        .last_run(UserInputSelection::Persisted(2))
                        .unwrap()
                        .run_id,
                    unrelated.run_id
                );
                assert!(
                    !results.admit(&issued, 1, [], || panic!("retired input reached admission"))
                );
                assert!(!results.admit(&staged, 1, [], || panic!(
                    "retired sample reached admission"
                )));
                results
                    .send(Message::RunCompleted {
                        target: issued.target.clone(),
                        run_id: issued.run_id,
                    })
                    .unwrap();
                assert!(!app.apply_execution_updates());
                let projected = app.problems[0].run.clone();
                drop(app);
                let mut rebuilt = rebuilt_view(&contest, &generation, &results, None);
                assert_eq!(rebuilt.problems[0].run, projected);
                rebuilt.problems[0].user_inputs = loaded_user_inputs(&[(1, "one")]);
                assert!(rebuilt.source_opened(0, removed));
                assert!(rebuilt.enqueue_user_input_snapshot(0, input, "one"));
                let fresh = rebuilt.take_user_input_run_request().unwrap();
                assert!(!fresh.source_lifetime.is_retired());
                assert!(results.admit(&fresh, 1, [], || true));
                results
                    .send(Message::RunStarted {
                        target: fresh.target.clone(),
                        run_id: fresh.run_id,
                    })
                    .unwrap();
                assert!(rebuilt.apply_execution_updates());
                let run = rebuilt.problems[0]
                    .user_inputs
                    .ready()
                    .unwrap()
                    .last_run(UserInputSelection::Persisted(1))
                    .unwrap();
                assert_eq!(
                    (run.run_id, run.status),
                    (fresh.run_id, UserInputRunStatus::Running)
                );
            }
        }
    }

    #[test]
    fn m2_rejecting_the_newest_user_input_keeps_the_accepted_run_for_that_row() {
        let (mut app, results, _) = store_app(&contest(1));
        app.problems[0].user_inputs = loaded_user_inputs(&[(1, "one")]);
        assert!(app.source_opened(0, source(&["A"], "A.py")));
        let target = UserInputRunTarget::Persisted(1);
        for _ in 0..2 {
            assert!(app.enqueue_user_input_snapshot(0, target, "one"));
        }
        let accepted = app.take_user_input_run_request().unwrap();
        let rejected = app.take_user_input_run_request().unwrap();
        results.admitted(&accepted, 1);
        results
            .send(Message::RunStarted {
                target: accepted.target.clone(),
                run_id: accepted.run_id,
            })
            .unwrap();
        assert!(app.apply_execution_updates());
        let displayed = |app: &WatchApp| {
            let run = app.problems[0]
                .user_inputs
                .ready()
                .unwrap()
                .last_run(UserInputSelection::Persisted(1))
                .unwrap();
            (run.run_id, run.status)
        };
        assert_eq!(
            displayed(&app),
            (rejected.run_id, UserInputRunStatus::Queued)
        );
        assert!(app.run_rejected(
            &rejected.target,
            rejected.run_id,
            Some("Reopen the contest".into())
        ));
        assert_eq!(
            displayed(&app),
            (accepted.run_id, UserInputRunStatus::Running)
        );
        assert_eq!(
            app.problems[0]
                .run_rejection
                .as_ref()
                .map(|(_, error)| error.as_str()),
            Some("Reopen the contest")
        );
        results
            .send(Message::RunCompleted {
                target: rejected.target.clone(),
                run_id: rejected.run_id,
            })
            .unwrap();
        assert!(!app.apply_execution_updates());
        assert_eq!(
            displayed(&app),
            (accepted.run_id, UserInputRunStatus::Running)
        );
    }

    #[test]
    fn m2_invalidated_other_task_does_not_hide_live_stress() {
        let contest = contest(2);
        let (mut app, results, generation) = store_app(&contest);
        assert!(app.source_opened(0, source(&["A", "B"], "A.py")));
        let active = app.queue_stress(0, 42).unwrap();
        assert_eq!(app.active_stress_identity(), None);
        results.admitted(&active, 1);
        assert_eq!(app.active_stress_identity(), Some((0, active.run_id)));
        results
            .send(Message::RunStarted {
                target: active.target.clone(),
                run_id: active.run_id,
            })
            .unwrap();
        app.apply_execution_updates();
        assert_eq!(app.active_stress_identity(), Some((0, active.run_id)));

        let removed = source(&["A", "B"], "B.py");
        assert!(app.source_opened(1, removed.clone()));
        app.problems[1].user_inputs = loaded_user_inputs(&[(1, "one")]);
        assert!(app.enqueue_user_input_snapshot(1, UserInputRunTarget::Persisted(1), "one"));
        let input = app.take_user_input_run_request().unwrap();
        assert_eq!(app.active_stress_identity(), Some((0, active.run_id)));
        assert!(app.run_rejected(&input.target, input.run_id, None));
        assert_eq!(app.active_stress_identity(), Some((0, active.run_id)));
        let staged = app.queue_run(1).unwrap();
        assert_eq!(app.active_stress_identity(), Some((0, active.run_id)));
        let (run_tx, run_rx) = std::sync::mpsc::channel();
        assert!(
            super::super::execute_frontend_action(
                &mut app,
                super::super::FrontendAction::StopStress,
                super::super::TerminalInputContext::new(&run_tx, None, None),
                super::super::FrontendActionControllers::default(),
            )
            .unwrap()
        );
        assert!(
            matches!(run_rx.try_recv().unwrap(), super::super::RunWorkerCommand::CancelStress { target, run_id }
            if active.matches(&target, run_id))
        );
        let revision = generation
            .source_gate(&staged.target.task_id)
            .remove_source(removed.name())
            .unwrap();
        results.source_removed(&generation, &staged.target, removed.name());
        app.apply_execution_updates();
        assert!(app.workspace_source_removed(
            staged.target.clone(),
            revision,
            removed.name().clone()
        ));
        assert!(staged.source_lifetime.is_retired());
        results.admitted(&staged, 1);
        app.apply_execution_updates();

        let live = app.active_stress_identity();
        drop(app);
        let mut rebuilt = rebuilt_view(&contest, &generation, &results, None);
        assert_eq!(rebuilt.active_stress_identity(), Some((0, active.run_id)));
        assert_eq!(live, rebuilt.active_stress_identity());

        assert!(rebuilt.source_opened(1, removed));
        let accepted = rebuilt.queue_run(1).unwrap();
        assert!(results.admit(&accepted, 1, [&active], || true));
        assert_eq!(rebuilt.active_stress_identity(), None);
        assert!(rebuilt.apply_execution_updates());
        assert_eq!(rebuilt.problems[0].stress.phase, StressPhase::Cancelled);
    }
}
